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
//! - Health-checks MCP `initialize` through the public tunnel URL over a
//!   96-second backoff schedule with exact DNS/connect/TLS/HTTP/body error
//!   classification, sanitized curl stderr logging, and a DNS-over-HTTPS
//!   fallback (pinning the resolved IP via `resolve = "<host>:443:<ip>"` so
//!   TLS SNI and Host stay intact). Keeps the tunnel alive and Connector URL
//!   copyable during DNS propagation and reports `ready_dns_warning` instead
//!   of killing a healthy tunnel when only local DNS lags.
//! - Stops immediately on kill switch, bridge disable, or app quit.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::mcp_server::MCP_PROTOCOL_VERSION;
use crate::state::AppCore;
use crate::{audit, mcp_server, options};

pub const PINNED_VERSION: &str = "2026.12.2";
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
    /// True in quick mode, where the Connector URL changes on every start.
    pub url_rotates: bool,
    /// The named tunnel hostname when a stable endpoint is configured.
    pub stable_endpoint: Option<String>,
    /// True when the quick-tunnel Connector URL was auto-copied to the clipboard
    /// on Ready (URL only, never the bearer token).
    pub auto_copied: bool,
}

#[derive(Debug, Clone)]
struct RuntimeState {
    phase: String,
    public_url: Option<String>,
    connector_url: Option<String>,
    health_ok: bool,
    detail: String,
    auto_copied: bool,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            phase: "disabled".to_string(),
            public_url: None,
            connector_url: None,
            health_ok: false,
            detail: "Tunnel is disabled (zero download, zero tunnel).".to_string(),
            auto_copied: false,
        }
    }
}

static STATE: Mutex<Option<RuntimeState>> = Mutex::new(None);
static DL_CHILD: GenSlot<Child> = GenSlot::new();
static TUNNEL_CHILD: GenSlot<Child> = GenSlot::new();
static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);
/// Generation of the worker that currently owns the tunnel, 0 when none.
/// A value different from `GENERATION` belongs to a stale worker (A-07).
static ACTIVE_GEN: AtomicU64 = AtomicU64::new(0);
static DL_BYTES: AtomicU64 = AtomicU64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// What `start_if_ready` should do when the MCP bridge reconciles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoStartAction {
    /// Tunnel is disabled, already running, or sitting in an explicit error
    /// state waiting for the user to retry.
    Skip,
    /// Tunnel is enabled and the pinned binary is on disk; launch the
    /// background worker (which verifies FIPS 180-4 SHA-256 off the UI thread
    /// without silently downloading).
    StartVerifiedOnWorker,
    /// Tunnel is enabled but the pinned binary is missing or wrong size; show
    /// an explicit status detail instead of showing Disabled or silently
    /// downloading on startup.
    ReportMissingBinary,
}

/// Pure decision for automatic tunnel startup on launch or bridge reconcile.
pub fn auto_start_action(
    tunnel_enabled: bool,
    worker_active: bool,
    phase: &str,
    binary_present: bool,
) -> AutoStartAction {
    if !tunnel_enabled || worker_active || phase != "disabled" {
        return AutoStartAction::Skip;
    }
    if binary_present {
        AutoStartAction::StartVerifiedOnWorker
    } else {
        AutoStartAction::ReportMissingBinary
    }
}

/// Child slot tagged with the worker generation that filled it (A-07), so a
/// stale worker can never take, kill or poll a newer worker's child.
pub(crate) struct GenSlot<T> {
    inner: Mutex<Option<(u64, T)>>,
}

impl<T> GenSlot<T> {
    pub(crate) const fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    /// Stores `value` for generation `gen`, replacing whatever was there.
    /// Returns the displaced value so the caller can kill it (N-12). If the
    /// slot holds a newer generation, nothing is stored and the offered
    /// value is returned, so the older worker's own child is killed by the
    /// caller and never displaces the newer one (M-05).
    pub(crate) fn put(&self, gen: u64, value: T) -> Option<T> {
        match self.inner.lock() {
            Ok(mut guard) => {
                if guard.as_ref().is_some_and(|(stored, _)| gen < *stored) {
                    return Some(value);
                }
                guard.replace((gen, value)).map(|(_, old)| old)
            }
            Err(_) => Some(value),
        }
    }

    /// Takes the value whatever its generation (used by `stop`).
    pub(crate) fn take_any(&self) -> Option<T> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .map(|(_, value)| value)
    }

    /// Takes the value only if it belongs to generation `gen`.
    pub(crate) fn take_if_gen(&self, gen: u64) -> Option<T> {
        let mut guard = self.inner.lock().ok()?;
        if guard.as_ref().is_some_and(|(stored, _)| *stored == gen) {
            guard.take().map(|(_, value)| value)
        } else {
            None
        }
    }

    /// Runs `f` on the value only if it belongs to generation `gen`.
    pub(crate) fn with_gen<R>(&self, gen: u64, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        let mut guard = self.inner.lock().ok()?;
        match guard.as_mut() {
            Some((stored, value)) if *stored == gen => Some(f(value)),
            _ => None,
        }
    }
}

/// Per-launch random tag for `.part` names, so a download left running by a
/// crashed launch never shares a file with this launch (N-11). Falls back to
/// the process id as 8 hex digits if the system random source fails.
pub(crate) fn launch_nonce() -> &'static str {
    static NONCE: OnceLock<String> = OnceLock::new();
    NONCE.get_or_init(new_launch_nonce).as_str()
}

fn new_launch_nonce() -> String {
    crate::mcp_server::random_hex(4).unwrap_or_else(|_| format!("{:08x}", std::process::id()))
}

/// Name of the partial download file for worker generation `gen`.
pub(crate) fn part_file_name(gen: u64) -> String {
    format!("{}.{}.{gen}.part", ARTIFACT.filename, launch_nonce())
}

/// Names in `names` that are `cloudflared-*.part` files left by another
/// launch, that is, without the current launch's `nonce` (M-04).
pub(crate) fn stale_part_files(names: &[String], nonce: &str) -> Vec<String> {
    let marker = format!(".{nonce}.");
    names
        .iter()
        .filter(|n| n.starts_with("cloudflared-") && n.ends_with(".part") && !n.contains(&marker))
        .cloned()
        .collect()
}

/// Deletes `.part` files of earlier launches in `dir` (M-04). Files of this
/// launch are kept. Errors are ignored.
pub(crate) fn remove_stale_parts(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let stale = stale_part_files(&names, launch_nonce());
    for name in &stale {
        let _ = fs::remove_file(dir.join(name));
    }
    if !stale.is_empty() {
        log::info!("removed {} stale part files", stale.len());
    }
}

/// True when a worker of the current generation owns the tunnel.
pub(crate) fn current_worker_active() -> bool {
    let active = ACTIVE_GEN.load(Ordering::SeqCst);
    active != 0 && active == GENERATION.load(Ordering::SeqCst)
}

/// True while the tunnel is starting, running or downloading, that is when
/// an update install would cut a live Connector URL (A-11, Req 6.2).
pub fn is_active() -> bool {
    let phase = read_state().phase;
    current_worker_active() || (phase != "disabled" && phase != "error")
}

fn set_state(phase: &str, detail: &str, public_url: Option<String>, health_ok: bool) {
    let connector_url = public_url.as_ref().map(|u| format!("{u}/mcp"));
    if let Ok(mut guard) = STATE.lock() {
        *guard = Some(RuntimeState {
            phase: phase.to_string(),
            public_url,
            connector_url,
            health_ok,
            detail: detail.to_string(),
            auto_copied: false,
        });
    }
}

fn set_auto_copied(copied: bool) {
    if let Ok(mut guard) = STATE.lock() {
        if let Some(rt) = guard.as_mut() {
            rt.auto_copied = copied;
        }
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

/// PIDs from `procs` whose executable lies inside `dir`, in input order.
/// `Path::starts_with` compares whole components, so a sibling folder whose
/// name merely begins with the same text (`tunnel-evil`) never matches.
pub fn select_stale(procs: &[(u32, PathBuf)], dir: &Path) -> Vec<u32> {
    procs
        .iter()
        .filter(|(_, path)| path.starts_with(dir))
        .map(|(pid, _)| *pid)
        .collect()
}

/// Confirms a stale `cloudflared` candidate still points at an executable
/// inside `dir` and carries its original start time before signalling it.
pub(crate) fn stale_process_still_matches(
    exe_path: Option<&Path>,
    dir: &Path,
    live_start: Option<u64>,
    expected_start: Option<u64>,
) -> bool {
    let Some(exe) = exe_path else {
        return false;
    };
    let (Some(live), Some(expected)) = (live_start, expected_start) else {
        return false;
    };
    live == expected && exe.starts_with(dir)
}

/// Ends `cloudflared` processes left behind by an earlier run of Rusty Muse
/// (A-11, Req 6.8). Only executables inside our own tunnel folder are
/// touched; any other `cloudflared` on the machine is left alone. Never
/// fails startup: every problem is logged and skipped.
pub fn cleanup_stale(dir: &Path) {
    remove_stale_parts(dir);
    let Ok(dir) = fs::canonicalize(dir) else {
        return;
    };
    let own = std::process::id();
    let scanned: Vec<(u32, PathBuf, Option<u64>)> = list_cloudflared_processes()
        .into_iter()
        .filter(|(pid, _)| *pid != own)
        .map(|(pid, path)| {
            let start = crate::computer_use::process_start_time(pid);
            (pid, fs::canonicalize(&path).unwrap_or(path), start)
        })
        .collect();
    let pairs: Vec<(u32, PathBuf)> = scanned
        .iter()
        .map(|(pid, path, _)| (*pid, path.clone()))
        .collect();
    let stale = select_stale(&pairs, &dir);
    if stale.is_empty() {
        return;
    }
    let ended = stale
        .iter()
        .filter(|pid| {
            let expected_start = scanned
                .iter()
                .find(|(p, _, _)| p == *pid)
                .and_then(|(_, _, start)| *start);
            end_process_verified(**pid, &dir, expected_start)
        })
        .count();
    log::info!(
        "ended {ended} of {} stale cloudflared process(es) from an earlier run",
        stale.len()
    );
}

/// Running processes whose image name starts with `cloudflared`, with the
/// full path of their executable.
#[cfg(windows)]
fn list_cloudflared_processes() -> Vec<(u32, PathBuf)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut found = Vec::new();
    // SAFETY: the snapshot handle is checked and closed; the entry is sized
    // as the API requires and only read after a successful call.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            log::warn!("could not list processes for the stale cloudflared check");
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.to_ascii_lowercase().starts_with("cloudflared") {
                let pid = entry.th32ProcessID;
                if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let mut buf = [0u16; 1024];
                    let mut size = buf.len() as u32;
                    if QueryFullProcessImageNameW(
                        process,
                        PROCESS_NAME_WIN32,
                        windows::core::PWSTR(buf.as_mut_ptr()),
                        &mut size,
                    )
                    .is_ok()
                    {
                        let path = String::from_utf16_lossy(&buf[..size as usize]);
                        found.push((pid, PathBuf::from(path)));
                    }
                    let _ = CloseHandle(process);
                }
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// Running processes whose executable name starts with `cloudflared`, with
/// the path `/proc/<pid>/exe` points at.
#[cfg(not(windows))]
fn list_cloudflared_processes() -> Vec<(u32, PathBuf)> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let exe = fs::read_link(entry.path().join("exe")).ok()?;
            let name = exe.file_name()?.to_string_lossy().to_ascii_lowercase();
            name.starts_with("cloudflared").then_some((pid, exe))
        })
        .collect()
}

/// Terminates one stale process only after re-verifying its executable path
/// and start time while holding its process handle. True when it was ended.
#[cfg(windows)]
pub(crate) fn end_process_verified(pid: u32, dir: &Path, expected: Option<u64>) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    // SAFETY: the handle is checked before use and closed afterwards; holding it
    // keeps Windows from reusing the PID between verification and termination.
    unsafe {
        let Ok(process) = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) else {
            log::warn!("could not open stale cloudflared process {pid}");
            return false;
        };
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let exe = if QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok()
        {
            let raw = PathBuf::from(String::from_utf16_lossy(&buf[..size as usize]));
            Some(fs::canonicalize(&raw).unwrap_or(raw))
        } else {
            None
        };
        let live_start = crate::computer_use::process_start_time(pid);
        if !stale_process_still_matches(exe.as_deref(), dir, live_start, expected) {
            let _ = CloseHandle(process);
            log::warn!("skipping stale cloudflared pid {pid}: exe or start time changed");
            return false;
        }
        let ok = TerminateProcess(process, 1).is_ok();
        let _ = CloseHandle(process);
        if !ok {
            log::warn!("could not end stale cloudflared process {pid}");
        }
        ok
    }
}

/// Sends SIGTERM, then SIGKILL after 500 ms only if `/proc/<pid>/exe` and the
/// process start time still match the initial scan.
#[cfg(not(windows))]
pub(crate) fn end_process_verified(pid: u32, dir: &Path, expected: Option<u64>) -> bool {
    let still_matches = || {
        let exe = fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|p| fs::canonicalize(&p).unwrap_or(p));
        let live_start = crate::computer_use::process_start_time(pid);
        stale_process_still_matches(exe.as_deref(), dir, live_start, expected)
    };
    if !still_matches() {
        return false;
    }
    let signal = |name: &str| {
        Command::new("kill")
            .args([name, &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if !signal("-TERM") {
        log::warn!("could not signal stale cloudflared process {pid}");
        return false;
    }
    thread::sleep(Duration::from_millis(500));
    if still_matches() && !signal("-KILL") {
        log::warn!("stale cloudflared process {pid} did not end");
        return false;
    }
    true
}

/// Places a freshly spawned `cloudflared` in a job object that Windows closes
/// when Rusty Muse exits for any reason, which ends the child with it
/// (A-11, Req 6.9). Failures are logged and the tunnel runs without it.
#[cfg(windows)]
fn assign_to_app_job(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_BASIC_LIMIT_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    // The raw handle value, kept for the whole process lifetime and never
    // closed: closing it is what kills the children, and that happens when
    // the process exits.
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        // SAFETY: the job handle is checked; the limit structure is a plain
        // value passed with its exact size.
        unsafe {
            let job = match CreateJobObjectW(None, windows::core::PCWSTR::null()) {
                Ok(job) => job,
                Err(error) => {
                    log::warn!("could not create the cloudflared job object: {error}");
                    return None;
                }
            };
            let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                    LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    ..Default::default()
                },
                ..Default::default()
            };
            if let Err(error) = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) {
                log::warn!("could not set the cloudflared job object limits: {error}");
                return None;
            }
            Some(job.0 as usize)
        }
    });
    let Some(job) = *job else {
        return;
    };
    // SAFETY: both handles are live: the job is never closed and the child
    // handle is owned by `child`, which outlives this call.
    let assigned = unsafe {
        AssignProcessToJobObject(
            HANDLE(job as *mut core::ffi::c_void),
            HANDLE(child.as_raw_handle()),
        )
    };
    if let Err(error) = assigned {
        log::warn!("could not tie cloudflared to the app lifetime: {error}");
    }
}

/// Asks the kernel to send SIGTERM to `cloudflared` when Rusty Muse exits
/// for any reason (A-11, Req 6.9).
#[cfg(target_os = "linux")]
fn set_parent_death_signal(cmd: &mut Command) {
    use std::os::raw::{c_int, c_ulong};
    use std::os::unix::process::CommandExt;

    extern "C" {
        fn prctl(option: c_int, ...) -> c_int;
    }
    const PR_SET_PDEATHSIG: c_int = 1;
    const SIGTERM: c_ulong = 15;

    // SAFETY: the closure runs in the forked child before exec and only
    // calls `prctl`, which is async-signal-safe and touches no shared state.
    unsafe {
        cmd.pre_exec(|| {
            prctl(PR_SET_PDEATHSIG, SIGTERM);
            Ok(())
        });
    }
}

pub fn binary_path(app: &AppHandle) -> PathBuf {
    tunnel_dir(app).join(ARTIFACT.filename)
}

/// Cheap size-only check for the Options snapshot; never trust it to start the binary.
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
    let kind = configured_mode(app);
    let stable_endpoint = match &kind {
        TunnelMode::Named { hostname } => Some(hostname.clone()),
        TunnelMode::Quick => None,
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
        url_rotates: url_rotates_warning(&kind).is_some(),
        stable_endpoint,
        auto_copied: rt.auto_copied,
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

fn kill_child(child: Option<Child>) {
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Stops any active download or `cloudflared` subprocess immediately.
/// `ACTIVE_GEN` is left alone: bumping `GENERATION` makes the running worker
/// stale, and its `WorkerGuard` clears its own generation when it exits.
pub fn stop() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    CANCEL_FLAG.store(true, Ordering::SeqCst);
    kill_child(DL_CHILD.take_any());
    kill_child(TUNNEL_CHILD.take_any());
    DL_BYTES.store(0, Ordering::Relaxed);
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
    if let Ok(entries) = fs::read_dir(tunnel_dir(app)) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("cloudflared-") && name.ends_with(".part") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    audit::record(
        "tunnel",
        "cancel",
        "allowed",
        "cloudflared",
        "user cancelled",
    );
    crate::tray::sync_tunnel_link_item(app, false);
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
    crate::tray::sync_tunnel_link_item(app, false);
    options::notify_changed(app);
    Ok(())
}

/// Starts the tunnel automatically on launch or bridge reconcile ONLY when
/// `tunnel_enabled` is true and the pinned binary is already installed. Runs
/// FIPS 180-4 SHA-256 verification on the background worker thread so startup
/// and Options edits never block on hashing ~56 MB synchronously (A16-01/02).
pub fn start_if_ready(app: &AppHandle) {
    let config = app.state::<AppCore>().config_snapshot();
    let phase = read_state().phase;
    match auto_start_action(
        config.tunnel_enabled,
        current_worker_active(),
        &phase,
        binary_is_installed(app),
    ) {
        AutoStartAction::Skip => {}
        AutoStartAction::ReportMissingBinary => {
            set_state(
                "error",
                &format!(
                    "Tunnel is enabled, but pinned cloudflared {} is missing or changed. Click Enable tunnel to download and verify it.",
                    PINNED_VERSION
                ),
                None,
                false,
            );
            options::notify_changed(app);
        }
        AutoStartAction::StartVerifiedOnWorker => {
            let _ = start_worker(app, false);
        }
    }
}

/// Enables the built-in Cloudflare quick tunnel (downloading `cloudflared` on
/// first enable with pinned SHA-256 verification), starts it with the loopback
/// Host header flag, and verifies MCP `initialize` through the public URL.
pub fn enable(app: &AppHandle) -> Result<(), String> {
    start_worker(app, true)
}

fn start_worker(app: &AppHandle, allow_download: bool) -> Result<(), String> {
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
    if current_worker_active() {
        return Ok(());
    }

    // Any worker recorded in ACTIVE_GEN is stale now. Claim the slot for the
    // new generation unless a concurrent enable already claimed a newer one.
    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let mut active = ACTIVE_GEN.load(Ordering::SeqCst);
    loop {
        if active > gen {
            return Ok(());
        }
        match ACTIVE_GEN.compare_exchange(active, gen, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(now) => active = now,
        }
    }
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    DL_BYTES.store(0, Ordering::Relaxed);
    let port = app.state::<AppCore>().config_snapshot().mcp_port;
    let bin = binary_path(app);
    let dir = tunnel_dir(app);
    let app_clone = app.clone();

    if GENERATION.load(Ordering::SeqCst) == gen {
        crate::reconnect_ui::reset_dismissed_early();
        crate::tray::sync_tunnel_link_item(app, false);
        set_state(
            "starting",
            "Verifying cloudflared and starting built-in tunnel...",
            None,
            false,
        );
        options::notify_changed(app);
    }

    let spawned = thread::Builder::new()
        .name("muse-tunnel".to_string())
        .spawn(move || {
            let guard = WorkerGuard::new(gen);
            let outcome = run_worker(&app_clone, gen, &dir, &bin, port, &token, allow_download);
            // Clear the flag before notifying, so Options sees the final
            // state. The guard only matters when `run_worker` panics.
            drop(guard);
            if GENERATION.load(Ordering::SeqCst) == gen {
                crate::tray::sync_tunnel_link_item(&app_clone, false);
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
        let _ = ACTIVE_GEN.compare_exchange(gen, 0, Ordering::SeqCst, Ordering::SeqCst);
        let msg = format!("could not spawn tunnel worker: {error}");
        if GENERATION.load(Ordering::SeqCst) == gen {
            set_state("error", &msg, None, false);
            options::notify_changed(app);
        }
        return Err(msg);
    }
    Ok(())
}

/// Owns the worker-active flag for one tunnel generation. Its `Drop` also runs
/// while a panic unwinds, so a worker that panics can never leave the flag set
/// and block every later Enable tunnel (A-10, Req 5.5). It clears `ACTIVE_GEN`
/// only while that still holds its own generation (A-07). A guard from a stale
/// generation leaves the state alone, since a newer worker owns it.
struct WorkerGuard {
    gen: u64,
}

impl WorkerGuard {
    fn new(gen: u64) -> Self {
        Self { gen }
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let own = self.gen;
        let _ = ACTIVE_GEN.compare_exchange(own, 0, Ordering::SeqCst, Ordering::SeqCst);
        if GENERATION.load(Ordering::SeqCst) != own {
            return;
        }
        if thread::panicking() {
            log::error!("tunnel worker panicked");
            set_state(
                "error",
                "Tunnel worker stopped unexpectedly. Press Enable tunnel to retry.",
                None,
                false,
            );
        }
    }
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
    allow_download: bool,
) -> Result<(), String> {
    if !binary_is_installed_verified(bin) {
        if !allow_download {
            return Err(format!(
                "pinned cloudflared {} failed SHA-256 verification on startup; click Enable tunnel to re-download and verify it",
                PINNED_VERSION
            ));
        }
        download_and_verify(app, gen, dir, bin)?;
        if is_stale(gen) {
            return Ok(());
        }
    }
    start_and_monitor(app, gen, bin, port, token)
}

/// Size plus pinned SHA-256 check; required before anything starts the binary.
fn binary_is_installed_verified(bin: &Path) -> bool {
    let Ok(meta) = fs::metadata(bin) else {
        return false;
    };
    if !meta.is_file() || meta.len() != ARTIFACT.size {
        return false;
    }
    sha256_file(bin).is_ok_and(|hex| hex == ARTIFACT.sha256)
}

#[derive(Debug)]
enum DownloadPoll {
    Done(std::process::ExitStatus),
    StillRunning,
    Displaced,
}

/// Deletes the partial download file when dropped unless disarmed after the
/// verified file is renamed into place (P-08).
struct PartFileGuard {
    path: Option<PathBuf>,
}

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Polls this generation's download child, removing `part` immediately when
/// displaced by a newer worker/stop or when `try_wait` returns an error (P-08).
fn poll_download_slot(
    slot: &GenSlot<Child>,
    gen: u64,
    part: &Path,
) -> Result<DownloadPoll, String> {
    match slot.with_gen(gen, |c| c.try_wait()) {
        Some(Ok(Some(status))) => {
            let _ = slot.take_if_gen(gen);
            Ok(DownloadPoll::Done(status))
        }
        Some(Ok(None)) => Ok(DownloadPoll::StillRunning),
        Some(Err(e)) => {
            kill_child(slot.take_if_gen(gen));
            let _ = fs::remove_file(part);
            Err(format!("download wait error: {e}"))
        }
        None => {
            let _ = fs::remove_file(part);
            Ok(DownloadPoll::Displaced)
        }
    }
}

fn download_and_verify(app: &AppHandle, gen: u64, dir: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("could not create tunnel folder: {e}"))?;
    remove_stale_parts(dir);
    let part = dir.join(part_file_name(gen));
    let _ = fs::remove_file(&part);
    let mut part_guard = PartFileGuard::new(part.clone());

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
    kill_child(DL_CHILD.put(gen, child));

    let mut last_pct: u8 = 255;
    loop {
        if is_stale(gen) {
            kill_child(DL_CHILD.take_if_gen(gen));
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
        // Only this generation's child is polled; an empty slot or one
        // holding another generation means `stop` took ours.
        let finished = match poll_download_slot(&DL_CHILD, gen, &part)? {
            DownloadPoll::Done(status) => Some(status),
            DownloadPoll::StillRunning => None,
            DownloadPoll::Displaced => return Ok(()),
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
    part_guard.disarm();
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
    // The download child ends with the app, like `cloudflared` (Req 8.1).
    #[cfg(target_os = "linux")]
    set_parent_death_signal(&mut cmd);
    match cmd.spawn() {
        Ok(child) => {
            #[cfg(windows)]
            assign_to_app_job(&child);
            Ok(child)
        }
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
                set_parent_death_signal(&mut wget);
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

/// Backoff delays (seconds) between health-check attempts (total = 96 s).
pub const HEALTH_BACKOFF_SECS: &[u64] = &[2, 2, 3, 3, 4, 5, 5, 6, 8, 8, 10, 10, 10, 10, 10];

/// Structured outcome of a single tunnel health-check attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthCheckError {
    DnsResolve(String),
    Connect(String),
    Tls(String),
    HttpStatus(u16),
    InvalidBody(String),
    Other(i32, String),
}

impl HealthCheckError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::DnsResolve(_) => "dns_resolve",
            Self::Connect(_) => "connect",
            Self::Tls(_) => "tls",
            Self::HttpStatus(_) => "http_status",
            Self::InvalidBody(_) => "invalid_body",
            Self::Other(_, _) => "curl_error",
        }
    }

    pub fn user_message(&self, host: &str) -> String {
        match self {
            Self::DnsResolve(detail) => format!(
                "Could not resolve {host} locally (DNS propagation or VPN/local resolver lag): {detail}"
            ),
            Self::Connect(detail) => format!("Could not connect to {host}: {detail}"),
            Self::Tls(detail) => format!("TLS handshake failed for {host}: {detail}"),
            Self::HttpStatus(code) => format!("Tunnel reached, but returned HTTP {code}"),
            Self::InvalidBody(detail) => format!("Unexpected MCP initialize response: {detail}"),
            Self::Other(code, detail) => format!("curl exit {code}: {detail}"),
        }
    }
}

/// Sanitizes curl stderr into one safe line (never contains tokens or bodies).
pub fn sanitize_curl_stderr(raw: &str) -> String {
    let single: String = raw
        .chars()
        .map(|ch| {
            if ch.is_control() || ch == '\r' || ch == '\n' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let trimmed = single.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = crate::logging::redact(&trimmed);
    crate::util::truncate_chars(&redacted, 160)
}

/// Maps a curl exit code + stderr into a structured `HealthCheckError`.
pub fn classify_curl_error(exit_code: i32, stderr: &str) -> HealthCheckError {
    let detail = sanitize_curl_stderr(stderr);
    let safe_detail = if detail.is_empty() {
        format!("curl exit {exit_code}")
    } else {
        detail
    };
    match exit_code {
        6 => HealthCheckError::DnsResolve(safe_detail),
        7 | 28 => HealthCheckError::Connect(safe_detail),
        35 | 51 | 58 | 60 => HealthCheckError::Tls(safe_detail),
        other => HealthCheckError::Other(other, safe_detail),
    }
}

/// Extracts the first IPv4 A record from Cloudflare's DoH `application/dns-json` response.
pub fn parse_doh_a_record(json_text: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(json_text).ok()?;
    let answers = val.get("Answer")?.as_array()?;
    for entry in answers {
        let rr_type = entry.get("type").and_then(serde_json::Value::as_u64);
        if rr_type != Some(1) {
            continue;
        }
        let Some(ip) = entry.get("data").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if ip.parse::<std::net::Ipv4Addr>().is_ok() {
            return Some(ip.to_string());
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthLoopOutcome {
    Ready { via_doh: bool },
    ReadyDnsWarning { last_error: String },
    Failed { reason: String },
    Cancelled,
}

/// Pure testable retry loop over `HEALTH_BACKOFF_SECS` (96 s total).
/// Keeps a live tunnel running on persistent local DNS failure (`ReadyDnsWarning`).
#[allow(clippy::too_many_arguments)]
pub fn run_health_check_loop(
    host: &str,
    delays_secs: &[u64],
    mut is_cancelled: impl FnMut() -> bool,
    mut is_child_alive: impl FnMut() -> bool,
    mut check_direct: impl FnMut() -> Result<(), HealthCheckError>,
    mut resolve_doh: impl FnMut() -> Option<String>,
    mut check_pinned: impl FnMut(&str) -> Result<(), HealthCheckError>,
    mut sleep_secs: impl FnMut(u64),
    mut on_waiting: impl FnMut(usize, usize, &HealthCheckError),
) -> HealthLoopOutcome {
    let total = delays_secs.len();
    let mut last_err: Option<HealthCheckError> = None;
    let mut pinned_ip: Option<String> = None;

    for (idx, delay) in delays_secs.iter().enumerate() {
        if is_cancelled() {
            return HealthLoopOutcome::Cancelled;
        }
        if !is_child_alive() {
            return HealthLoopOutcome::Failed {
                reason: "cloudflared exited during health check".to_string(),
            };
        }
        match check_direct() {
            Ok(()) => return HealthLoopOutcome::Ready { via_doh: false },
            Err(err) => {
                if matches!(err, HealthCheckError::DnsResolve(_)) {
                    if pinned_ip.is_none() {
                        pinned_ip = resolve_doh();
                    }
                    if let Some(ref ip) = pinned_ip {
                        if check_pinned(ip).is_ok() {
                            return HealthLoopOutcome::Ready { via_doh: true };
                        }
                    }
                }
                on_waiting(idx + 1, total, &err);
                last_err = Some(err);
                if idx + 1 < total {
                    sleep_secs(*delay);
                }
            }
        }
    }

    match last_err {
        Some(HealthCheckError::DnsResolve(detail)) if is_child_alive() => {
            HealthLoopOutcome::ReadyDnsWarning {
                last_error: format!(
                    "Tunnel process is running, but local health check could not resolve {host} (local DNS or VPN lag: {detail}). Muse cloud may still reach it; test in Settings, Connectors."
                ),
            }
        }
        Some(other) => HealthLoopOutcome::Failed {
            reason: other.user_message(host),
        },
        None => HealthLoopOutcome::Failed {
            reason: format!("health check did not run for {host}"),
        },
    }
}

/// Secret store name of the Cloudflare named tunnel token.
pub const TUNNEL_SECRET: &str = "tunnel-token";

/// Checks a named tunnel public hostname and returns it trimmed and
/// lowercased. Only a plain DNS name is accepted: LDH labels of 1 to 63
/// characters that do not start or end with a hyphen, at least two labels,
/// at most 253 characters, and never a `trycloudflare.com` name.
pub fn validate_hostname(raw: &str) -> Result<String, String> {
    let host = raw.trim().to_ascii_lowercase();
    if host.is_empty() {
        return Err("Enter the public hostname of your Cloudflare tunnel.".to_string());
    }
    if host.len() > 253 {
        return Err("The hostname is longer than 253 characters.".to_string());
    }
    if host == "trycloudflare.com" || host.ends_with(".trycloudflare.com") {
        return Err("Use a hostname on your own domain, not trycloudflare.com.".to_string());
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err("Use a public domain name, not localhost.".to_string());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return Err("Enter a full hostname such as mcp.example.com.".to_string());
    }
    if labels
        .last()
        .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("Enter a domain name, not an IP address.".to_string());
    }
    for label in labels {
        if label.is_empty()
            || label.len() > 63
            || !label.bytes().all(is_ldh_byte)
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return Err("Use only the hostname: letters, digits, hyphens and dots.".to_string());
        }
    }
    Ok(host)
}

/// A lowercase letter, a digit or a hyphen.
fn is_ldh_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
}

/// Checks the shape of a Cloudflare named tunnel token: at most 4096
/// characters, no whitespace, standard base64 (padded or not) of a JSON object
/// with non-empty string fields `a`, `t` and `s`. The token is never echoed in
/// the error text.
pub fn validate_tunnel_token(raw: &str) -> Result<(), String> {
    const INVALID: &str = "Not a Cloudflare tunnel token. Copy it from the tunnel page.";
    if raw.is_empty() || raw.len() > 4096 || raw.chars().any(char::is_whitespace) {
        return Err(INVALID.to_string());
    }
    let mut padded = raw.to_string();
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let Ok(bytes) = crate::util::base64_decode(&padded) else {
        return Err(INVALID.to_string());
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Err(INVALID.to_string());
    };
    let Some(object) = value.as_object() else {
        return Err(INVALID.to_string());
    };
    let has = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| !text.is_empty())
    };
    if has("a") && has("t") && has("s") {
        Ok(())
    } else {
        Err(INVALID.to_string())
    }
}

/// Which kind of Cloudflare tunnel the worker runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelMode {
    /// Quick tunnel on trycloudflare.com. Its URL changes on every start.
    Quick,
    /// Remotely managed named tunnel with a fixed public hostname.
    Named { hostname: String },
}

/// Named mode needs both a saved hostname and a stored tunnel token.
pub fn tunnel_mode(hostname: Option<&str>, has_token: bool) -> TunnelMode {
    match hostname {
        Some(hostname) if has_token => TunnelMode::Named {
            hostname: hostname.to_string(),
        },
        _ => TunnelMode::Quick,
    }
}

/// Resolves the tunnel mode for starting `cloudflared`. Fails closed when a
/// named hostname is saved but its token file is missing or cannot be read or
/// decrypted, so a corrupt/migrated secret never silently downgrades to a
/// public quick tunnel.
pub fn resolve_start_mode(
    hostname: Option<&str>,
    secret_exists: bool,
    loaded_token: Option<&str>,
) -> Result<TunnelMode, String> {
    match (hostname, loaded_token) {
        (Some(host), Some(secret)) if !secret.is_empty() => Ok(TunnelMode::Named {
            hostname: host.to_string(),
        }),
        (Some(host), _) if secret_exists => Err(format!(
            "Saved permanent connection secret for {host} could not be read or decrypted. \
             Reconnect in Rusty Options to store a fresh secret."
        )),
        (Some(host), _) => Err(format!(
            "Saved permanent connection hostname {host} is missing its stored secret. \
             Reconnect or clear the saved connection in Rusty Options."
        )),
        (None, _) => Ok(TunnelMode::Quick),
    }
}

/// The folder holding `config.json` and the secret store files.
pub fn config_dir(app: &AppHandle) -> Option<PathBuf> {
    let core = app.state::<AppCore>();
    let dir = core.paths.config_file.parent()?.to_path_buf();
    Some(dir)
}

/// The mode the saved configuration selects: named when a hostname is saved
/// and a tunnel token file is present, quick otherwise. Uses a metadata check
/// instead of decrypting the secret on every UI snapshot.
pub fn configured_mode(app: &AppHandle) -> TunnelMode {
    let Some(hostname) = app.state::<AppCore>().config_snapshot().tunnel_hostname else {
        return TunnelMode::Quick;
    };
    let has_token =
        config_dir(app).is_some_and(|dir| crate::secret_store::exists(&dir, TUNNEL_SECRET));
    tunnel_mode(Some(&hostname), has_token)
}

/// The cloudflared arguments for `mode`. The named tunnel token is never an
/// argument; it is passed only through the `TUNNEL_TOKEN` environment variable.
pub fn cloudflared_args(mode: &TunnelMode, local_url: &str, host_header: &str) -> Vec<String> {
    if let TunnelMode::Named { .. } = mode {
        return vec![
            "tunnel".to_string(),
            "--no-autoupdate".to_string(),
            "run".to_string(),
        ];
    }
    vec![
        "tunnel".to_string(),
        "--no-autoupdate".to_string(),
        "--url".to_string(),
        local_url.to_string(),
        "--http-host-header".to_string(),
        host_header.to_string(),
    ]
}

/// The warning shown when the Connector URL will not survive a restart.
pub fn url_rotates_warning(mode: &TunnelMode) -> Option<&'static str> {
    match mode {
        TunnelMode::Quick => Some(QUICK_URL_ROTATES),
        TunnelMode::Named { .. } => None,
    }
}

const QUICK_URL_ROTATES: &str = "Quick tunnel URL changes every time the tunnel or Rusty Muse \
    restarts; set up a stable endpoint to keep the muse.ai connector URL fixed.";

/// Validates and returns the URL-only clipboard payload for quick-tunnel
/// handoff. Rejects anything that is not a plain `https://<host>/mcp` URL with
/// no whitespace, credentials, query or fragment so a bearer token can never
/// enter the handoff clipboard payload.
pub fn handoff_copy_payload(connector_url: &str) -> Result<String, String> {
    let trimmed = connector_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("invalid connector URL".to_string());
    }
    let parsed = tauri::Url::parse(trimmed).map_err(|_| "invalid connector URL".to_string())?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || parsed.path() != "/mcp"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("handoff payload must be a plain https://<host>/mcp URL".to_string());
    }
    Ok(trimmed.to_string())
}

/// Inputs for deciding what URL handoff actions run when a tunnel becomes Ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffContext {
    pub tunnel_enabled: bool,
    pub auto_copy_enabled: bool,
    pub reconnect_open: bool,
    pub options_open: bool,
    pub main_visible: bool,
    pub dismissed_early: bool,
}

/// Actions taken when a tunnel reaches Ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandoffPlan {
    pub copy_url_to_clipboard: bool,
    pub open_reconnect_ui: bool,
    pub send_notification: bool,
}

/// Pure URL handoff decision when a tunnel reaches Ready.
/// Disabled tunnels and stable named endpoints never trigger popups, auto-copy,
/// or notifications.
pub fn plan_ready_handoff(mode: &TunnelMode, ctx: HandoffContext) -> HandoffPlan {
    if !ctx.tunnel_enabled || matches!(mode, TunnelMode::Named { .. }) {
        return HandoffPlan {
            copy_url_to_clipboard: false,
            open_reconnect_ui: false,
            send_notification: false,
        };
    }
    let open_reconnect_ui =
        !ctx.reconnect_open && !ctx.options_open && ctx.main_visible && !ctx.dismissed_early;
    let send_notification = !ctx.reconnect_open && !open_reconnect_ui && !ctx.options_open;
    HandoffPlan {
        copy_url_to_clipboard: ctx.auto_copy_enabled,
        open_reconnect_ui,
        send_notification,
    }
}

/// Notification title and body when a quick tunnel reaches Ready and the
/// reconnect UI is not already visible. Contains no token and no URL.
pub fn ready_notification_text(auto_copied: bool) -> (&'static str, &'static str) {
    const TITLE: &str = "Rusty Muse tunnel ready";
    if auto_copied {
        (
            TITLE,
            "New quick-tunnel link copied to clipboard. Paste it to Mira. Token unchanged, do not paste token.",
        )
    } else {
        (
            TITLE,
            "New quick-tunnel link is ready. Open tunnel link from the tray or click to copy it for Mira. Token unchanged, do not paste token.",
        )
    }
}

fn handle_tunnel_ready(app: &AppHandle, kind: &TunnelMode, connector_url: &str) {
    let config = app.state::<AppCore>().config_snapshot();
    let is_quick_ready = matches!(kind, TunnelMode::Quick) && config.tunnel_enabled;
    crate::tray::sync_tunnel_link_item(app, is_quick_ready);

    let plan = plan_ready_handoff(
        kind,
        HandoffContext {
            tunnel_enabled: config.tunnel_enabled,
            auto_copy_enabled: config.tunnel_auto_copy_url,
            reconnect_open: crate::reconnect_ui::is_open(app),
            options_open: app
                .get_webview_window(options::OPTIONS_WINDOW_LABEL)
                .is_some(),
            main_visible: app.state::<AppCore>().phase_now() == crate::state::Phase::Visible,
            dismissed_early: crate::reconnect_ui::was_dismissed_early(),
        },
    );

    let mut auto_copied = false;
    if plan.copy_url_to_clipboard {
        if let Ok(payload) = handoff_copy_payload(connector_url) {
            match crate::platform::copy_text_to_clipboard(&payload) {
                Ok(()) => {
                    auto_copied = true;
                    set_auto_copied(true);
                    log::info!("quick-tunnel Connector URL auto-copied to clipboard");
                    audit::record(
                        "tunnel",
                        "auto_copy_url",
                        "allowed",
                        "clipboard",
                        "copied URL only (token excluded)",
                    );
                }
                Err(error) => {
                    log::warn!("could not auto-copy quick-tunnel URL: {error}");
                }
            }
        }
    }
    options::notify_changed(app);

    if plan.open_reconnect_ui {
        let app_open = app.clone();
        let _ = app.run_on_main_thread(move || {
            crate::reconnect_ui::open_for_ready(&app_open);
        });
    } else if plan.send_notification {
        let (title, body) = ready_notification_text(auto_copied);
        crate::notify::toast_with_action(app, title, body, "Open tunnel link", |app_cb| {
            let app_open = app_cb.clone();
            let _ = app_cb.run_on_main_thread(move || {
                crate::reconnect_ui::open_for_ready(&app_open);
            });
        });
    }
}

fn start_and_monitor(
    app: &AppHandle,
    gen: u64,
    bin: &Path,
    port: u16,
    token: &str,
) -> Result<(), String> {
    let hostname = app.state::<AppCore>().config_snapshot().tunnel_hostname;
    let dir = config_dir(app);
    let secret_exists = dir
        .as_deref()
        .is_some_and(|d| crate::secret_store::exists(d, TUNNEL_SECRET));
    let tunnel_token = dir
        .as_deref()
        .and_then(|d| crate::secret_store::load(d, TUNNEL_SECRET));
    let kind = resolve_start_mode(hostname.as_deref(), secret_exists, tunnel_token.as_deref())?;
    let (starting, named_url, endpoint_note) = match &kind {
        TunnelMode::Named { hostname } => (
            format!("Starting Cloudflare named tunnel for {hostname}..."),
            Some(format!("https://{hostname}")),
            format!("Stable endpoint https://{hostname}/mcp"),
        ),
        TunnelMode::Quick => (
            "Starting Cloudflare quick tunnel...".to_string(),
            None,
            QUICK_URL_ROTATES.to_string(),
        ),
    };
    set_state("starting", &starting, None, false);
    options::notify_changed(app);

    let local_url = format!("http://127.0.0.1:{port}");
    let host_header = format!("127.0.0.1:{port}");
    let mut cmd = Command::new(bin);
    cmd.args(cloudflared_args(&kind, &local_url, &host_header))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let (TunnelMode::Named { .. }, Some(secret)) = (&kind, tunnel_token.as_deref()) {
        // The token goes only to the child's environment, never argv or logs.
        cmd.env("TUNNEL_TOKEN", secret);
    }
    configure_hidden(&mut cmd);

    #[cfg(target_os = "linux")]
    set_parent_death_signal(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not launch cloudflared: {e}"))?;
    #[cfg(windows)]
    assign_to_app_job(&child);
    let stderr = child.stderr.take();
    let stdout = child.stdout.take();
    kill_child(TUNNEL_CHILD.put(gen, child));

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

    // A named tunnel's public URL is known up front, so only a quick tunnel
    // waits for cloudflared to print its trycloudflare.com URL.
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut found_url: Option<String> = named_url;
    while found_url.is_none() && Instant::now() < deadline {
        if is_stale(gen) {
            kill_child(TUNNEL_CHILD.take_if_gen(gen));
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
                if let Some(status) = tunnel_child_exit(gen) {
                    return Err(format!("cloudflared exited early (status {status})"));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let Some(public_url) = found_url else {
        kill_child(TUNNEL_CHILD.take_if_gen(gen));
        return Err("timed out waiting for trycloudflare.com URL".to_string());
    };
    drop(rx);
    let connector_url = format!("{public_url}/mcp");
    let host = public_url
        .strip_prefix("https://")
        .unwrap_or(&public_url)
        .to_string();
    set_state(
        "waiting_dns",
        &format!(
            "Waiting for DNS propagation for {host} (up to 96 s; Connector URL is ready to copy)... {endpoint_note}"
        ),
        Some(public_url.clone()),
        false,
    );
    options::notify_changed(app);

    let started_at = Instant::now();
    let app_wait = app.clone();
    let host_wait = host.clone();
    let pub_wait = public_url.clone();
    let outcome = run_health_check_loop(
        &host,
        HEALTH_BACKOFF_SECS,
        || is_stale(gen),
        || tunnel_child_exit(gen).is_none(),
        || health_check_tunnel(&connector_url, &host, token, None),
        || query_doh_ipv4(&host),
        |ip| health_check_tunnel(&connector_url, &host, token, Some(ip)),
        |secs| {
            let step_end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < step_end {
                if is_stale(gen) {
                    return;
                }
                thread::sleep(Duration::from_millis(250));
            }
        },
        |attempt, total, err| {
            let elapsed = started_at.elapsed().as_secs();
            let msg = err.user_message(&host_wait);
            log::info!(
                "tunnel health check attempt {attempt}/{total} elapsed={elapsed}s host={host_wait} kind={} detail=\"{}\"",
                err.kind(),
                sanitize_curl_stderr(&msg)
            );
            let phase = if matches!(err, HealthCheckError::DnsResolve(_)) {
                "waiting_dns"
            } else {
                "health_checking"
            };
            set_state(
                phase,
                &format!("Attempt {attempt}/{total} ({elapsed}s): {msg}"),
                Some(pub_wait.clone()),
                false,
            );
            options::notify_changed(&app_wait);
        },
    );

    match outcome {
        HealthLoopOutcome::Cancelled => {
            kill_child(TUNNEL_CHILD.take_if_gen(gen));
            return Ok(());
        }
        HealthLoopOutcome::Failed { reason } => {
            kill_child(TUNNEL_CHILD.take_if_gen(gen));
            return Err(reason);
        }
        HealthLoopOutcome::Ready { via_doh } => {
            let mode = if via_doh {
                "health check passed via DoH IP pinning"
            } else {
                "health check passed"
            };
            log::info!("built-in tunnel ready host={host} ({mode})");
            audit::record("tunnel", "ready", "allowed", &host, mode);
            set_state(
                "ready",
                &format!("Tunnel ready ({mode}). {endpoint_note}"),
                Some(public_url),
                true,
            );
            handle_tunnel_ready(app, &kind, &connector_url);
        }
        HealthLoopOutcome::ReadyDnsWarning { last_error } => {
            log::warn!("built-in tunnel running with local DNS warning host={host}: {last_error}");
            audit::record(
                "tunnel",
                "ready_dns_warning",
                "allowed",
                &host,
                "local DNS failed after 96s; tunnel kept alive for Muse cloud",
            );
            set_state(
                "ready_dns_warning",
                &format!("{last_error} {endpoint_note}"),
                Some(public_url),
                false,
            );
            handle_tunnel_ready(app, &kind, &connector_url);
        }
    }

    // Keep monitoring child lifetime until stopped or killed.
    loop {
        if is_stale(gen) {
            kill_child(TUNNEL_CHILD.take_if_gen(gen));
            return Ok(());
        }
        if let Some(status) = tunnel_child_exit(gen) {
            return Err(format!("cloudflared exited unexpectedly (status {status})"));
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// Exit status of generation `gen`'s `cloudflared` if it has exited. `None`
/// while it runs, and also when the slot holds no child of this generation,
/// so a stale worker never polls a newer worker's process.
fn tunnel_child_exit(gen: u64) -> Option<std::process::ExitStatus> {
    TUNNEL_CHILD
        .with_gen(gen, |c| c.try_wait().ok().flatten())
        .flatten()
}

/// Queries Cloudflare DoH for an IPv4 A record as a health-check-only fallback
/// when the system DNS resolver has not propagated a new `trycloudflare.com` name.
fn query_doh_ipv4(host: &str) -> Option<String> {
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let url = format!("https://1.1.1.1/dns-query?name={host}&type=A");
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "--silent",
        "--show-error",
        "--max-time",
        "6",
        "-H",
        "Accept: application/dns-json",
        &url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_hidden(&mut cmd);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&output.stdout);
    parse_doh_a_record(&body)
}

/// Calls MCP `initialize` through the public tunnel URL using `curl --config -`
/// so the bearer token is passed via stdin only (never argv, never temp file,
/// never logged). Optionally pins `resolved_ip` via `resolve = "<host>:443:<ip>"`
/// while preserving TLS SNI and the HTTP `Host` header.
fn health_check_tunnel(
    connector_url: &str,
    host: &str,
    token: &str,
    resolved_ip: Option<&str>,
) -> Result<(), HealthCheckError> {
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
        .map_err(|e| HealthCheckError::Other(-1, format!("could not run {curl_bin}: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let safe_url = connector_url.replace(['"', '\r', '\n'], "");
        let safe_host = host.replace(['"', '\r', '\n'], "");
        let safe_tok = token.replace(['"', '\r', '\n'], "");
        let safe_body = body.replace('"', "\\\"");
        let resolve_line = resolved_ip
            .map(|ip| {
                let safe_ip = ip.replace(['"', '\r', '\n'], "");
                format!("resolve = \"{safe_host}:443:{safe_ip}\"\n")
            })
            .unwrap_or_default();
        let cfg_text = format!(
            "url = \"{safe_url}\"\nrequest = \"POST\"\n{resolve_line}header = \"Authorization: Bearer {safe_tok}\"\nheader = \"Content-Type: application/json\"\nheader = \"Accept: application/json, text/event-stream\"\ndata = \"{safe_body}\"\n"
        );
        stdin
            .write_all(cfg_text.as_bytes())
            .map_err(|e| HealthCheckError::Other(-1, format!("stdin config write failed: {e}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| HealthCheckError::Other(-1, format!("health check wait failed: {e}")))?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(classify_curl_error(code, &stderr));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (resp_body, code_str) = match text.rsplit_once('\n') {
        Some((b, c)) => (b, c.trim()),
        None => ("", text.trim()),
    };
    let status_code = code_str.parse::<u16>().unwrap_or(0);
    if status_code != 200 {
        return Err(HealthCheckError::HttpStatus(status_code));
    }
    if !resp_body.contains("protocolVersion") {
        return Err(HealthCheckError::InvalidBody(
            "response missing protocolVersion".to_string(),
        ));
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
    fn hostname_validation_accepts_dns_names_and_rejects_the_rest() {
        assert_eq!(
            validate_hostname("MCP.Example.com"),
            Ok("mcp.example.com".to_string())
        );
        assert_eq!(
            validate_hostname("a-b.c.example.org"),
            Ok("a-b.c.example.org".to_string())
        );

        let long_label = format!("{}.example.com", "a".repeat(64));
        let label = "a".repeat(63);
        let too_long = [label.as_str(); 4].join(".");
        assert_eq!(too_long.len(), 255);
        let rejected = [
            "",
            "example",
            "https://x.example.com",
            "x.example.com/mcp",
            "x.example.com:443",
            "-bad.example.com",
            "bad-.example.com",
            long_label.as_str(),
            too_long.as_str(),
            "under_score.example.com",
            "abc.trycloudflare.com",
            "trycloudflare.com",
            "127.0.0.1",
            "169.254.169.254",
            "10.0.0.1",
            "0.0.0.0",
            "api.localhost",
            "mcp .example.com",
            "mcp.exa\tmple.com",
        ];
        for raw in rejected {
            assert!(
                validate_hostname(raw).is_err(),
                "hostname {raw:?} must be rejected"
            );
        }
        assert_eq!(
            validate_hostname("mytrycloudflare.com"),
            Ok("mytrycloudflare.com".to_string())
        );
    }

    #[test]
    fn resolve_start_mode_fails_closed_when_saved_hostname_secret_is_unreadable() {
        assert_eq!(resolve_start_mode(None, false, None), Ok(TunnelMode::Quick));
        assert_eq!(
            resolve_start_mode(Some("u-abc.inventads.com"), true, Some("tok")),
            Ok(TunnelMode::Named {
                hostname: "u-abc.inventads.com".to_string()
            })
        );
        let corrupt = resolve_start_mode(Some("u-abc.inventads.com"), true, None)
            .expect_err("corrupt secret must fail closed");
        assert!(corrupt.contains("could not be read or decrypted"));
        let missing = resolve_start_mode(Some("u-abc.inventads.com"), false, None)
            .expect_err("missing secret must fail closed");
        assert!(missing.contains("missing its stored secret"));
    }

    #[test]
    fn tunnel_token_validation() {
        // base64 of {"a":"acct","t":"tunnel-uuid","s":"secret"}
        let padded = "eyJhIjoiYWNjdCIsInQiOiJ0dW5uZWwtdXVpZCIsInMiOiJzZWNyZXQifQ==";
        let unpadded = padded.trim_end_matches('=');
        assert_eq!(validate_tunnel_token(padded), Ok(()));
        assert_eq!(validate_tunnel_token(unpadded), Ok(()));

        // base64 of {"a":"acct","t":"tunnel-uuid"}, no secret
        let missing_secret = "eyJhIjoiYWNjdCIsInQiOiJ0dW5uZWwtdXVpZCJ9";
        let oversized = "A".repeat(4097);
        let with_space = format!("{} {}", &padded[..20], &padded[20..]);
        let with_newline = format!("{}\n{}", &padded[..20], &padded[20..]);
        let rejected = [
            "",
            "not a tunnel token",
            missing_secret,
            oversized.as_str(),
            with_space.as_str(),
            with_newline.as_str(),
        ];
        for raw in rejected {
            assert!(
                validate_tunnel_token(raw).is_err(),
                "token {raw:?} must be rejected"
            );
        }
    }

    #[test]
    fn mode_is_named_only_with_hostname_and_token() {
        assert_eq!(
            tunnel_mode(Some("mcp.example.com"), true),
            TunnelMode::Named {
                hostname: "mcp.example.com".to_string(),
            }
        );
        assert_eq!(tunnel_mode(Some("x.example.com"), false), TunnelMode::Quick);
        assert_eq!(tunnel_mode(None, true), TunnelMode::Quick);
        assert_eq!(tunnel_mode(None, false), TunnelMode::Quick);
    }

    #[test]
    fn named_args_carry_no_secret_and_no_quick_url() {
        let local = "http://127.0.0.1:47123";
        let header = "127.0.0.1:47123";
        let named = TunnelMode::Named {
            hostname: "mcp.example.com".to_string(),
        };
        let args = cloudflared_args(&named, local, header);
        assert_eq!(args, ["tunnel", "--no-autoupdate", "run"]);
        for arg in &args {
            let lower = arg.to_ascii_lowercase();
            for banned in ["token", TUNNEL_SECRET, "--url", "mcp.example.com"] {
                assert!(!lower.contains(banned), "{arg:?} contains {banned:?}");
            }
        }

        let quick = cloudflared_args(&TunnelMode::Quick, local, header);
        assert!(quick.iter().any(|arg| arg == "--url"));
        assert!(quick.iter().any(|arg| arg == local));
    }

    #[test]
    fn quick_mode_warns_that_the_url_rotates() {
        let warning = url_rotates_warning(&TunnelMode::Quick);
        assert!(
            warning.is_some_and(|text| text.contains("changes")),
            "quick mode must warn that the URL changes, got {warning:?}"
        );
        let named = TunnelMode::Named {
            hostname: "mcp.example.com".to_string(),
        };
        assert_eq!(url_rotates_warning(&named), None);
    }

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

    #[test]
    fn classify_curl_error_distinguishes_dns_connect_tls_and_other() {
        assert!(matches!(
            classify_curl_error(
                6,
                "curl: (6) Could not resolve host: abc.trycloudflare.com\n"
            ),
            HealthCheckError::DnsResolve(_)
        ));
        assert!(matches!(
            classify_curl_error(7, "Failed to connect"),
            HealthCheckError::Connect(_)
        ));
        assert!(matches!(
            classify_curl_error(28, "Operation timed out"),
            HealthCheckError::Connect(_)
        ));
        assert!(matches!(
            classify_curl_error(60, "SSL certificate problem"),
            HealthCheckError::Tls(_)
        ));
        assert!(matches!(
            classify_curl_error(52, "Empty reply"),
            HealthCheckError::Other(52, _)
        ));
        const { assert!(HEALTH_BACKOFF_SECS.len() >= 10) };
        let total: u64 = HEALTH_BACKOFF_SECS.iter().sum();
        assert!(total >= 90, "backoff must be >= 90s, got {total}s");
    }

    #[test]
    fn parse_doh_a_record_extracts_ipv4_only() {
        let json = r#"{"Status":0,"Answer":[{"name":"a.trycloudflare.com","type":28,"data":"2606:4700::1"},{"name":"a.trycloudflare.com","type":1,"data":"104.16.123.45"}]}"#;
        assert_eq!(parse_doh_a_record(json).as_deref(), Some("104.16.123.45"));
        assert_eq!(parse_doh_a_record(r#"{"Status":3}"#), None);
    }

    #[test]
    fn health_loop_handles_delayed_dns_doh_and_persistent_dns_warning() {
        // Delayed DNS succeeds on attempt 3.
        let mut count = 0;
        let ok = run_health_check_loop(
            "test.trycloudflare.com",
            &[1, 1, 1, 1],
            || false,
            || true,
            || {
                count += 1;
                if count < 3 {
                    Err(HealthCheckError::DnsResolve("nxdomain".into()))
                } else {
                    Ok(())
                }
            },
            || None,
            |_| Err(HealthCheckError::Connect("unused".into())),
            |_| {},
            |_, _, _| {},
        );
        assert_eq!(ok, HealthLoopOutcome::Ready { via_doh: false });

        // DoH IP pinning rescues local curl 6 failure.
        let doh = run_health_check_loop(
            "test.trycloudflare.com",
            &[1, 1],
            || false,
            || true,
            || Err(HealthCheckError::DnsResolve("nxdomain".into())),
            || Some("104.16.123.45".into()),
            |ip| {
                assert_eq!(ip, "104.16.123.45");
                Ok(())
            },
            |_| {},
            |_, _, _| {},
        );
        assert_eq!(doh, HealthLoopOutcome::Ready { via_doh: true });

        // Persistent local DNS failure keeps alive tunnel with warning.
        let warn = run_health_check_loop(
            "test.trycloudflare.com",
            &[1, 1],
            || false,
            || true,
            || Err(HealthCheckError::DnsResolve("nxdomain".into())),
            || None,
            |_| Err(HealthCheckError::Connect("unused".into())),
            |_| {},
            |_, _, _| {},
        );
        assert!(matches!(warn, HealthLoopOutcome::ReadyDnsWarning { .. }));

        // HTTP error fails hard with exact status message.
        let http_err = run_health_check_loop(
            "test.trycloudflare.com",
            &[1],
            || false,
            || true,
            || Err(HealthCheckError::HttpStatus(502)),
            || None,
            |_| Err(HealthCheckError::Connect("unused".into())),
            |_| {},
            |_, _, _| {},
        );
        assert!(matches!(http_err, HealthLoopOutcome::Failed { reason } if reason.contains("502")));
    }

    #[test]
    fn long_non_ascii_curl_errors_are_cut_on_a_character() {
        // A-10: cutting at byte 160 panicked when that byte was inside a
        // character, killing the tunnel worker.
        let two_byte = sanitize_curl_stderr(&"ü".repeat(200));
        assert!(two_byte.ends_with("..."));
        assert!(two_byte.chars().count() <= 163);
        let three_byte = sanitize_curl_stderr(&"€".repeat(200));
        assert!(three_byte.ends_with("..."));
        assert!(three_byte.chars().count() <= 163);
        assert_eq!(
            sanitize_curl_stderr("curl: (6)\r\nno host"),
            "curl: (6) no host"
        );
    }

    #[test]
    fn worker_guard_clears_flag_and_reports_error_when_worker_panics() {
        // A-10, Req 5.5: a panicking worker used to leave its active flag set,
        // so every later Enable tunnel returned Ok without starting anything.
        let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        ACTIVE_GEN.store(gen, Ordering::SeqCst);
        set_state("starting", "test", None, false);
        let outcome = std::panic::catch_unwind(|| {
            let _guard = WorkerGuard::new(gen);
            panic!("boom");
        });
        assert!(outcome.is_err());
        assert_ne!(ACTIVE_GEN.load(Ordering::SeqCst), gen);
        let state = read_state();
        assert_eq!(state.phase, "error");
        assert!(state.detail.contains("Enable tunnel"));
    }

    #[test]
    fn sanitize_curl_stderr_never_panics_on_arbitrary_unicode() {
        // Feature: beta5-audit-fixes, Property 5: Text helpers never panic on arbitrary Unicode
        // **Validates: Requirements 5.3**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let raw = rng.any_string(240);
            let line = sanitize_curl_stderr(&raw);
            assert!(
                line.chars().count() <= 163,
                "{line:?} is longer than the cap"
            );
            assert!(!line.chars().any(char::is_control));
        });
    }

    #[test]
    fn stale_worker_cannot_take_a_newer_generations_child() {
        // Feature: beta5-audit-fixes, Property 12: A stale worker cannot take a newer generation's child
        // **Validates: Requirements 9.1, 9.2, 9.3**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let slot_gen = rng.int_in(1, 1_000_000);
            let request_gen = if rng.coin() {
                slot_gen
            } else {
                rng.int_in(1, 1_000_000)
            };
            let value = rng.int_in(0, u64::from(u32::MAX)) as u32;
            let slot = GenSlot::<u32>::new();
            let _ = slot.put(slot_gen, value);
            let taken = slot.take_if_gen(request_gen);
            if slot_gen == request_gen {
                assert_eq!(taken, Some(value));
                assert_eq!(slot.take_any(), None);
            } else {
                assert_eq!(taken, None, "gen {request_gen} took gen {slot_gen}'s child");
                assert_eq!(slot.take_any(), Some(value));
            }
        });
    }

    #[test]
    fn stale_cleanup_selects_only_processes_inside_the_tunnel_folder() {
        // Feature: beta5-audit-fixes, Property 8: Stale cleanup selects only Rusty Muse's own cloudflared
        // **Validates: Requirements 6.8**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        let root = std::env::temp_dir();
        let dir = root.join("muse-tunnel-prop");
        let siblings = [
            "muse-tunnel-prop-evil",
            "muse-tunnel-prop2",
            "muse-tunnel-pro",
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let mut procs = Vec::new();
            let mut expected = Vec::new();
            let count = rng.int_in(0, 12);
            for _ in 0..count {
                let pid = rng.int_in(1, u64::from(u32::MAX)) as u32;
                let name = format!("cloudflared-{}", rng.int_in(0, 99));
                let kind = rng.int_in(0, 3);
                let path = match kind {
                    0 => dir.join(name),
                    1 => dir.join("nested").join(name),
                    2 => root.join(rng.pick(&siblings)).join(name),
                    _ => root.join("elsewhere").join(name),
                };
                if kind <= 1 {
                    expected.push(pid);
                }
                procs.push((pid, path));
            }
            rng.note("procs", &procs);
            assert_eq!(select_stale(&procs, &dir), expected);
        });
    }

    #[test]
    fn different_generations_use_different_part_files() {
        // A-07: a stale worker deleted or overwrote the newer worker's
        // download because both used the same `.part` name.
        assert_ne!(part_file_name(1), part_file_name(2));
        assert!(part_file_name(7).ends_with(".part"));
    }

    #[test]
    fn part_file_name_carries_a_per_launch_nonce() {
        // N-11: GENERATION restarts at 0 every launch, so without a nonce a
        // download left running by a crashed launch writes the same
        // `.1.part` file as the next launch's first download.
        // **Validates: Requirements 8.2**
        let nonce = launch_nonce();
        assert!(nonce.len() >= 8, "nonce {nonce:?} is too short");
        assert!(
            nonce.chars().all(|c| c.is_ascii_hexdigit()),
            "nonce {nonce:?} is not hex"
        );
        assert_eq!(launch_nonce(), nonce, "nonce changed within one launch");
        let name = part_file_name(1);
        assert!(name.contains(nonce), "{name} does not contain {nonce}");
        assert!(name.ends_with(".part"));
    }

    #[test]
    fn gen_slot_put_returns_the_displaced_value() {
        // N-12: put dropped a displaced child, and a dropped `Child` keeps
        // running, so the caller must get it back to kill it.
        // **Validates: Requirements 8.3**
        let slot = GenSlot::<u32>::new();
        assert_eq!(slot.put(1, 10), None);
        assert_eq!(slot.put(2, 20), Some(10));
        assert_eq!(slot.take_if_gen(1), None);
        assert_eq!(slot.take_if_gen(2), Some(20));
        assert_eq!(slot.take_any(), None);
    }

    #[test]
    fn stale_part_files_selects_other_launches_part_files() {
        // Feature: beta7-reaudit-fixes, Property 3: Only stale part files are selected
        // **Validates: Requirements 4.1, 4.2**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        let nonce = "a1b2c3d4";
        let fixed = [
            "cloudflared-2026.12.2",
            "cloudflared-2026.12.2.exe",
            "readme.txt",
            "other.part",
            "cloudflared-x.part.bak",
            "cloudflared-2026.12.2.1.part",
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let names = rng.vec_of(12, |rng| match rng.int_in(0, 3) {
                0 => format!("cloudflared-2026.12.2.{nonce}.{}.part", rng.int_in(1, 99)),
                1 => format!(
                    "cloudflared-2026.12.2.{:08x}.{}.part",
                    rng.int_in(0, u64::from(u32::MAX)),
                    rng.int_in(1, 99)
                ),
                _ => rng.pick(&fixed).to_string(),
            });
            rng.note("names", &names);
            let marker = format!(".{nonce}.");
            let expected: Vec<String> = names
                .iter()
                .filter(|n| {
                    n.starts_with("cloudflared-") && n.ends_with(".part") && !n.contains(&marker)
                })
                .cloned()
                .collect();
            assert_eq!(stale_part_files(&names, nonce), expected);
        });
    }

    #[test]
    fn stale_part_files_example_keeps_the_current_launchs_file() {
        // **Validates: Requirements 4.1, 4.2**
        let names = vec![
            "cloudflared-2026.12.2".to_string(),
            "cloudflared-x.deadbeef.1.part".to_string(),
            "cloudflared-2026.12.2.a1b2c3d4.1.part".to_string(),
        ];
        assert_eq!(
            stale_part_files(&names, "a1b2c3d4"),
            vec!["cloudflared-x.deadbeef.1.part".to_string()]
        );
    }

    // P-08 regression: a displaced download worker must delete its .part file.
    #[test]
    fn displaced_download_removes_its_part_file() {
        let dir = std::env::temp_dir().join(format!("muse-p08-displaced-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let part = dir.join(part_file_name(1));
        fs::write(&part, b"partial").expect("write part file");
        let slot = GenSlot::<Child>::new();
        let res = poll_download_slot(&slot, 1, &part);
        let exists_after = part.exists();
        let _ = fs::remove_dir_all(&dir);
        assert!(matches!(res, Ok(DownloadPoll::Displaced)), "res={res:?}");
        assert!(!exists_after, "displaced worker left its .part file behind");
    }

    // P-07: real filesystem test for remove_stale_parts.
    #[test]
    fn remove_stale_parts_deletes_only_other_launch_part_files_on_disk() {
        let dir = std::env::temp_dir().join(format!("muse-p07-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let stale_nonce = if launch_nonce() == "deadbeef" {
            "cafebabe"
        } else {
            "deadbeef"
        };
        let keep_bin = dir.join("cloudflared-2026.12.2.exe");
        let keep_cur = dir.join(part_file_name(1));
        let keep_other = dir.join("unrelated.part");
        let drop_old = dir.join(format!("cloudflared-2026.12.2.{stale_nonce}.1.part"));
        let drop_legacy = dir.join("cloudflared-2026.12.2.1.part");
        for path in [&keep_bin, &keep_cur, &keep_other, &drop_old, &drop_legacy] {
            fs::write(path, b"x").expect("seed file");
        }
        remove_stale_parts(&dir);
        let kept_bin = keep_bin.exists();
        let kept_cur = keep_cur.exists();
        let kept_other = keep_other.exists();
        let dropped_old = !drop_old.exists();
        let dropped_legacy = !drop_legacy.exists();
        let _ = fs::remove_dir_all(&dir);
        assert!(kept_bin, "installed binary must stay");
        assert!(kept_cur, "current launch part file must stay");
        assert!(kept_other, "unrelated .part file must stay");
        assert!(dropped_old, "older launch part file must be deleted");
        assert!(dropped_legacy, "legacy no-nonce part file must be deleted");
    }

    // P-08: RAII guard deletes the .part file on drop unless disarmed after rename.
    #[test]
    fn part_file_guard_deletes_on_drop_unless_disarmed() {
        let dir = std::env::temp_dir().join(format!("muse-p08-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let armed = dir.join("armed.part");
        let disarmed = dir.join("disarmed.part");
        fs::write(&armed, b"a").expect("write armed");
        fs::write(&disarmed, b"b").expect("write disarmed");
        {
            let _g = PartFileGuard::new(armed.clone());
        }
        {
            let mut g = PartFileGuard::new(disarmed.clone());
            g.disarm();
        }
        let armed_gone = !armed.exists();
        let disarmed_kept = disarmed.exists();
        let _ = fs::remove_dir_all(&dir);
        assert!(armed_gone, "armed guard must delete part file on drop");
        assert!(disarmed_kept, "disarmed guard must keep renamed file");
    }

    #[test]
    fn older_generation_never_displaces_a_newer_one() {
        // Feature: beta7-reaudit-fixes, Property 4: An older generation never displaces a newer one
        // **Validates: Requirements 5.1**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let stored_gen = rng.int_in(1, 1000);
            let offered_gen = rng.int_in(1, 1000);
            let a = rng.int_in(0, 1000) as u32;
            let b = a + 1;
            rng.note("gens", &(stored_gen, offered_gen));
            let slot = GenSlot::<u32>::new();
            assert_eq!(slot.put(stored_gen, a), None);
            let returned = slot.put(offered_gen, b);
            if offered_gen < stored_gen {
                assert_eq!(returned, Some(b), "older put was stored");
                assert_eq!(slot.take_if_gen(stored_gen), Some(a));
            } else {
                assert_eq!(returned, Some(a), "newer or equal put did not displace");
                assert_eq!(slot.take_if_gen(offered_gen), Some(b));
            }
        });
    }

    #[test]
    fn stale_process_verification_rejects_mismatched_dir_or_reused_pid() {
        let dir = Path::new("/opt/rusty-muse/tunnel");
        let good_exe = Path::new("/opt/rusty-muse/tunnel/cloudflared-2026.12.2");
        let other_exe = Path::new("/usr/bin/cloudflared");

        let check = stale_process_still_matches;
        assert!(check(Some(good_exe), dir, Some(100), Some(100)));
        assert!(!check(Some(other_exe), dir, Some(100), Some(100)));
        assert!(!check(Some(good_exe), dir, Some(200), Some(100)));
        assert!(!check(Some(good_exe), dir, None, Some(100)));
        assert!(!check(Some(good_exe), dir, Some(100), None));
        assert!(!check(None, dir, Some(100), Some(100)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn end_process_verified_does_not_kill_unrelated_process() {
        let dir = std::env::temp_dir().join(format!("muse-a10-06-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create wrong dir");
        let wrong_canon = fs::canonicalize(&dir).expect("canon wrong dir");

        let mut child = Command::new("sleep")
            .arg("15")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();

        let killed = end_process_verified(pid, &wrong_canon, Some(1));
        let still_alive = matches!(child.try_wait(), Ok(None));

        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&dir);

        assert!(!killed, "must refuse to kill unrelated process");
        assert!(still_alive, "unrelated sleep process must survive");
    }

    // A16-01 / A16-02: start_if_ready must not hold back startup after updates
    // and must not run 56 MB SHA-256 verification synchronously on the caller thread.
    #[test]
    fn start_if_ready_does_not_hold_or_hash_synchronously_on_caller_thread() {
        let src = include_str!("tunnel.rs");
        let fn_body = src
            .split("pub fn start_if_ready(")
            .nth(1)
            .and_then(|rest| rest.split("\npub fn enable(").next())
            .expect("start_if_ready body");
        assert!(
            !fn_body.contains("RECONNECT_HOLD"),
            "start_if_ready must not block auto-start behind RECONNECT_HOLD"
        );
        assert!(
            !fn_body.contains("binary_is_installed_verified"),
            "start_if_ready must verify SHA-256 on the worker thread, not synchronously on UI startup"
        );
    }

    #[test]
    fn auto_start_action_handles_enabled_disabled_error_and_missing_binary() {
        assert_eq!(
            auto_start_action(true, false, "disabled", true),
            AutoStartAction::StartVerifiedOnWorker
        );
        assert_eq!(
            auto_start_action(false, false, "disabled", true),
            AutoStartAction::Skip
        );
        assert_eq!(
            auto_start_action(true, true, "disabled", true),
            AutoStartAction::Skip
        );
        assert_eq!(
            auto_start_action(true, false, "error", true),
            AutoStartAction::Skip
        );
        assert_eq!(
            auto_start_action(true, false, "ready", true),
            AutoStartAction::Skip
        );
        assert_eq!(
            auto_start_action(true, false, "disabled", false),
            AutoStartAction::ReportMissingBinary
        );
    }

    // A16-05 (caught in fresh re-audit): start_worker must set phase to
    // "starting" before spawning the background thread so reconnect.js and
    // options.js never poll "disabled" while SHA-256 verification runs.
    #[test]
    fn start_worker_sets_starting_phase_before_spawning_worker_thread() {
        let src = include_str!("tunnel.rs").replace('\r', "");
        let fn_body = src
            .split("fn start_worker(")
            .nth(1)
            .and_then(|rest| rest.split("struct WorkerGuard").next())
            .expect("start_worker body");
        let set_pos = fn_body
            .find("set_state(\n        \"starting\",")
            .or_else(|| fn_body.find("set_state(\n            \"starting\","))
            .or_else(|| fn_body.find(r#"set_state("starting","#));
        let spawn_pos = fn_body
            .find(".spawn(move ||")
            .expect("spawn in start_worker");
        assert!(
            set_pos.is_some_and(|p| p < spawn_pos),
            "start_worker must transition phase to starting before spawning worker thread"
        );
    }

    // Group 4 hardening: configured_mode runs on every Options snapshot and must
    // check secret presence without decrypting DPAPI on every poll.
    #[test]
    fn configured_mode_does_not_decrypt_secret_on_every_snapshot() {
        let src = include_str!("tunnel.rs").replace('\r', "");
        let fn_body = src
            .split("pub fn configured_mode(")
            .nth(1)
            .and_then(|rest| rest.split("pub fn cloudflared_args(").next())
            .expect("configured_mode body");
        assert!(
            !fn_body.contains("secret_store::load"),
            "configured_mode must not call secret_store::load (DPAPI decrypt) on every snapshot"
        );
    }

    // beta.19: quick-tunnel URL handoff must validate URL-only copy payload,
    // plan Ready handoff cleanly (skipping named/disabled), and emit token-free
    // notification text.
    #[test]
    fn tunnel_exposes_url_only_handoff_planner_and_auto_copy_toggle() {
        let tunnel_src = include_str!("tunnel.rs");
        let options_html = include_str!("../../ui/options.html");
        assert!(
            tunnel_src.contains("pub fn handoff_copy_payload("),
            "tunnel.rs must define handoff_copy_payload for URL-only clipboard copy"
        );
        assert!(
            tunnel_src.contains("pub fn plan_ready_handoff("),
            "tunnel.rs must define plan_ready_handoff for Ready URL handoff decisions"
        );
        assert!(
            tunnel_src.contains("pub fn ready_notification_text("),
            "tunnel.rs must define ready_notification_text with no token or URL"
        );
        assert!(
            options_html.contains(r#"id="tunnel-auto-copy""#),
            "options.html must expose the optional auto-copy URL toggle"
        );
    }

    #[test]
    fn handoff_copy_payload_allows_only_plain_https_mcp_url_and_never_token() {
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let ok_url = "https://bright-river-demo.trycloudflare.com/mcp";
        let payload = handoff_copy_payload(ok_url).expect("valid connector URL");
        assert_eq!(payload, ok_url);
        assert!(!payload.contains(token));

        let with_query = format!("{ok_url}?token={token}");
        let with_fragment = format!("{ok_url}#{token}");
        let with_userinfo = format!("https://user:{token}@bright-river-demo.trycloudflare.com/mcp");
        let with_newline = format!("{ok_url}\nBearer {token}");
        for bad in [
            "",
            token,
            "http://bright-river-demo.trycloudflare.com/mcp",
            "https://bright-river-demo.trycloudflare.com/",
            with_query.as_str(),
            with_fragment.as_str(),
            with_userinfo.as_str(),
            with_newline.as_str(),
        ] {
            assert!(
                handoff_copy_payload(bad).is_err(),
                "handoff_copy_payload must reject {bad:?}"
            );
        }
    }

    #[test]
    fn plan_ready_handoff_skips_named_and_disabled_and_respects_visibility() {
        let named = TunnelMode::Named {
            hostname: "mcp.example.com".to_string(),
        };
        let all_on = HandoffContext {
            tunnel_enabled: true,
            auto_copy_enabled: true,
            reconnect_open: false,
            options_open: false,
            main_visible: true,
            dismissed_early: false,
        };
        assert_eq!(
            plan_ready_handoff(&named, all_on),
            HandoffPlan {
                copy_url_to_clipboard: false,
                open_reconnect_ui: false,
                send_notification: false,
            },
            "stable named endpoint must skip popup, auto-copy, and notification"
        );

        let disabled = HandoffContext {
            tunnel_enabled: false,
            ..all_on
        };
        assert_eq!(
            plan_ready_handoff(&TunnelMode::Quick, disabled),
            HandoffPlan {
                copy_url_to_clipboard: false,
                open_reconnect_ui: false,
                send_notification: false,
            },
            "disabled tunnel must never copy, popup, or notify"
        );

        // Quick tunnel, default auto_copy=false, main visible: opens reconnect UI without auto-copy or toast spam.
        let relaunch = HandoffContext {
            auto_copy_enabled: false,
            ..all_on
        };
        assert_eq!(
            plan_ready_handoff(&TunnelMode::Quick, relaunch),
            HandoffPlan {
                copy_url_to_clipboard: false,
                open_reconnect_ui: true,
                send_notification: false,
            }
        );

        // Quick tunnel, reconnect UI already visible (e.g. post-update): no duplicate popup or notification.
        let update_open = HandoffContext {
            reconnect_open: true,
            ..all_on
        };
        assert_eq!(
            plan_ready_handoff(&TunnelMode::Quick, update_open),
            HandoffPlan {
                copy_url_to_clipboard: true,
                open_reconnect_ui: false,
                send_notification: false,
            }
        );

        // Quick tunnel, hidden in tray or dismissed early: sends notification instead of stealing focus.
        let hidden = HandoffContext {
            main_visible: false,
            auto_copy_enabled: false,
            ..all_on
        };
        assert_eq!(
            plan_ready_handoff(&TunnelMode::Quick, hidden),
            HandoffPlan {
                copy_url_to_clipboard: false,
                open_reconnect_ui: false,
                send_notification: true,
            }
        );
        let dismissed = HandoffContext {
            dismissed_early: true,
            auto_copy_enabled: false,
            ..all_on
        };
        assert_eq!(
            plan_ready_handoff(&TunnelMode::Quick, dismissed),
            HandoffPlan {
                copy_url_to_clipboard: false,
                open_reconnect_ui: false,
                send_notification: true,
            }
        );
    }

    #[test]
    fn ready_notification_text_has_no_token_and_no_url() {
        for auto_copied in [false, true] {
            let (title, body) = ready_notification_text(auto_copied);
            let combined = format!("{title} {body}").to_ascii_lowercase();
            assert!(!combined.contains("http://"));
            assert!(!combined.contains("https://"));
            assert!(!combined.contains("trycloudflare"));
            assert!(!combined.contains("bearer"));
            assert!(!title.contains('\u{2014}') && !body.contains('\u{2014}'));
            assert!(body.contains("Mira"));
            assert!(body.contains("Token unchanged"));
        }
    }
}
