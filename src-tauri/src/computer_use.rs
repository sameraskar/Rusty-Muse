//! Local computer use policy engine, pure-Rust PNG/Base64 encoders, AI process
//! tracker, and MCP tool dispatch.
//!
//! Disabled by default. Levels:
//! - `Off`: zero tools exposed or callable.
//! - `ObserveOnly`: only `computer_screenshot` exposed.
//! - `AskEveryAction`: every input action requires native approval (default Deny).
//! - `TrustedAllowlist`: skips per-action approval only for foreground apps
//!   listed in `allowed_apps`.
//! - `TrustedChat`: skips per-action approval for all non-denied apps during
//!   an active Trusted chat session (`30m`, `2h`, or `forever` until revoke,
//!   kill switch, or the level leaving Trusted chat, which revokes every
//!   side-chat token). Elevated actions follow `elevated_policy`
//!   (`Ask` by default). No invented automatic sensitive-app denylist is used;
//!   only the user's `denied_apps` applies.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{self, ComputerUseConfig, ComputerUseLevel, ElevatedPolicy};
use crate::{audit, dialogs};

pub const MAX_TYPE_CHARS: usize = 500;
pub const RATE_LIMIT_MAX: usize = 30;
pub const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundApp {
    pub process_name: String,
    pub elevated: bool,
    /// Process ID of the foreground window's owner, when the backend knows it.
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthContext {
    pub trusted_active: bool,
    pub chat_label: Option<String>,
}

/// A process Rusty Muse started for the AI.
#[derive(Debug)]
struct Tracked {
    /// Handle to our direct child. Holding it pins the PID: Windows cannot
    /// reuse the number while the handle is open, and Linux cannot reuse it
    /// before the child is reaped.
    child: Option<Child>,
    pid: u32,
    elevated: bool,
    /// Start time of a handle-less entry, so a reused PID is never signalled.
    started: Option<u64>,
}

static SPAWNED: Mutex<Vec<Tracked>> = Mutex::new(Vec::new());
static APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Stores the `AppHandle` at startup so post-kill elevated launch aborts can
/// notify the user even from background MCP request threads.
pub fn set_app_handle(app: tauri::AppHandle) {
    let _ = APP_HANDLE.set(app);
}

/// How long the kill switch waits for each signalled process to exit.
const KILL_WAIT: Duration = Duration::from_millis(500);

/// What one kill switch press did to the processes Rusty Muse started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KillReport {
    /// Process trees that were stopped.
    pub killed: usize,
    /// Elevated processes that could not be stopped or safely identified.
    pub elevated_survivors: usize,
    /// Non-elevated processes (or surviving descendants) that did not stop.
    pub stuck: usize,
    /// PIDs of elevated processes that may still be running.
    pub elevated_pids: Vec<u32>,
    /// PIDs of non-elevated processes or descendants that did not stop.
    pub stuck_pids: Vec<u32>,
}

/// Records surviving descendant `(pid, start_time)` entries into `report`
/// (deduplicated and sorted) and re-tracks them in `survivors` so subsequent
/// kill switch presses retry them safely using their verified start time (Q-01).
fn record_tree_survivors(
    report: &mut KillReport,
    survivors: &mut Vec<Tracked>,
    descendants: &[(u32, u64)],
    parent_elevated: bool,
) {
    for &(dpid, dstart) in descendants {
        if parent_elevated {
            push_unique_pid(&mut report.elevated_pids, dpid);
            report.elevated_survivors = report.elevated_pids.len();
        } else if !report.elevated_pids.contains(&dpid) {
            push_unique_pid(&mut report.stuck_pids, dpid);
            report.stuck = report.stuck_pids.len();
        }
        if let Some(existing) = survivors.iter_mut().find(|entry| entry.pid == dpid) {
            if parent_elevated {
                existing.elevated = true;
            }
        } else {
            survivors.push(Tracked {
                child: None,
                pid: dpid,
                elevated: parent_elevated,
                started: Some(dstart),
            });
        }
    }
}

fn push_unique_pid(list: &mut Vec<u32>, pid: u32) {
    if !list.contains(&pid) {
        list.push(pid);
        list.sort_unstable();
    }
}

fn track(entry: Tracked) {
    if let Ok(mut list) = SPAWNED.lock() {
        prune(&mut list);
        list.push(entry);
    }
}

/// Test hook: tracks a PID with no handle and no start time, as if the OS had
/// reused the number of a process the AI started.
#[cfg(all(test, target_os = "linux"))]
fn track_pid_for_test(pid: u32) {
    track(Tracked {
        child: None,
        pid,
        elevated: false,
        started: None,
    });
}

/// Drops entries whose process is gone. `try_wait` also reaps exited
/// children, so no zombie is left behind on Linux.
fn prune(list: &mut Vec<Tracked>) {
    list.retain_mut(|entry| match entry.child.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(None)),
        None => match entry.started {
            Some(started) => process_start_time(entry.pid) == Some(started),
            None => process_start_time(entry.pid).is_some(),
        },
    });
}

#[cfg(windows)]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    crate::computer_windows::process_start_time(pid)
}

/// Start time of a live process (field 22 of `/proc/<pid>/stat`, clock ticks
/// since boot), or `None` when it is gone or a zombie.
#[cfg(target_os = "linux")]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after) = stat.rsplit_once(')')?;
    let mut fields = after.split_whitespace();
    let state = fields.next()?;
    if state == "Z" || state == "X" {
        return None;
    }
    // `fields` now starts at field 4, so field 22 is 18 places further on.
    fields.nth(18)?.parse().ok()
}

/// Waits up to `limit` for a signalled child to exit, reaping it if it does.
fn reap_within(child: &mut Child, limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => return false,
        }
    }
}

/// Stops a child Rusty Muse holds a handle for, with its descendants. The
/// held handle keeps the PID from being reused while the tree is signalled.
/// Returns `(root_stopped, surviving_descendants_with_start)`.
fn stop_owned_child(child: &mut Child, started: Option<u64>) -> (bool, Vec<(u32, u64)>) {
    let surviving = kill_pid_tree(child.id(), started);
    let _ = child.kill();
    (reap_within(child, KILL_WAIT), surviving)
}

/// Tries to stop an elevated process Rusty Muse has no handle for, and
/// returns `(may_still_be_running, surviving_descendants_with_start)`. It is
/// signalled only while its start time still matches the recorded one; with
/// no recorded start time it is never signalled.
fn elevated_survives(pid: u32, started: Option<u64>) -> (bool, Vec<(u32, u64)>) {
    let Some(started) = started else {
        return (true, Vec::new());
    };
    if process_start_time(pid) != Some(started) {
        return (false, Vec::new());
    }
    let surviving = kill_pid_tree(pid, Some(started));
    let start = Instant::now();
    while start.elapsed() < KILL_WAIT {
        if process_start_time(pid) != Some(started) {
            return (false, surviving);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    (process_start_time(pid) == Some(started), surviving)
}

/// Picks the descendants of `root_pid` from a process table of
/// `(pid, parent_pid, creation_time)`, ascending by pid. A process counts only
/// when its creation time is later than its parent's, so a reused parent PID
/// never pulls in an unrelated tree.
// Only the Windows kill path and the tests call it.
#[cfg_attr(not(any(test, windows)), allow(dead_code))]
pub fn select_descendants(procs: &[(u32, u32, u64)], root_pid: u32, root_start: u64) -> Vec<u32> {
    let mut selected: Vec<(u32, u64)> = vec![(root_pid, root_start)];
    let mut grew = true;
    while grew {
        grew = false;
        for &(pid, parent, time) in procs {
            if selected.iter().any(|&(p, _)| p == pid) {
                continue;
            }
            let parent_time = selected.iter().find(|&&(p, _)| p == parent);
            if parent_time.is_some_and(|&(_, parent_time)| time > parent_time) {
                selected.push((pid, time));
                grew = true;
            }
        }
    }
    let mut pids: Vec<u32> = selected.iter().skip(1).map(|&(pid, _)| pid).collect();
    pids.sort_unstable();
    pids
}

/// Counts kill switch presses. An approval captured under an older epoch is stale.
pub static KILL_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Current kill switch epoch.
pub fn kill_epoch() -> u64 {
    KILL_EPOCH.load(Ordering::SeqCst)
}

/// Advances the kill switch epoch and returns the new value.
pub fn bump_kill_epoch() -> u64 {
    KILL_EPOCH.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
}

/// Whether an approval captured at epoch `captured` may still run at epoch `current`.
pub fn approval_still_valid(captured: u64, current: u64) -> bool {
    captured == current
}

/// Whether a process launched at `epoch_before` must be stopped immediately
/// because the kill switch ran before it was registered.
pub(crate) fn should_abort_spawned_after_kill(epoch_before: u64, epoch_after: u64) -> bool {
    epoch_after != epoch_before
}

/// Builds the user-visible and audit-log detail when the kill switch fired
/// while a command was still launching (such as during a UAC/polkit prompt).
pub(crate) fn format_post_kill_launch_abort(report: &KillReport) -> String {
    let mut parts = vec!["kill switch ran during command launch".to_string()];
    if !report.elevated_pids.is_empty() {
        let pids = report
            .elevated_pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!(
            "{} elevated process(es) (PID {pids}) may still be running; close them yourself",
            report.elevated_pids.len()
        ));
    }
    if !report.stuck_pids.is_empty() {
        let pids = report
            .stuck_pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!(
            "{} stuck process(es) (PID {pids}) did not stop",
            report.stuck_pids.len()
        ));
    }
    parts.join("; ")
}

fn abort_spawned_after_kill(command: &str) -> String {
    let report = kill_ai_processes();
    let detail = format_post_kill_launch_abort(&report);
    log::warn!("post-kill command launch abort for {command}: {detail}");
    audit::record(
        "computer_use",
        "computer_run_command",
        "denied",
        command,
        &detail,
    );
    let has_survivors = !report.elevated_pids.is_empty() || !report.stuck_pids.is_empty();
    if has_survivors {
        let Some(app) = APP_HANDLE.get() else {
            return detail;
        };
        crate::notify::toast(
            app,
            "Rusty Muse Kill Switch: process may still be running",
            &detail,
        );
    }
    detail
}

/// Re-checks live computer-use policy and kill epoch after an approval dialog
/// returns and before injecting input, capturing, or launching a command.
pub(crate) fn verify_post_approval_computer_policy(
    live_cfg: &ComputerUseConfig,
    requires_input: bool,
    command_and_elevated: Option<(&str, bool)>,
    epoch_before: u64,
    epoch_now: u64,
) -> Result<(), String> {
    if !approval_still_valid(epoch_before, epoch_now) {
        return Err("approval voided by the kill switch".to_string());
    }
    if live_cfg.level == ComputerUseLevel::Off {
        return Err("computer use was disabled during approval".to_string());
    }
    if requires_input && live_cfg.level == ComputerUseLevel::ObserveOnly {
        return Err("computer use changed to observe-only during approval".to_string());
    }
    if let Some((command, elevated)) = command_and_elevated {
        if command_is_denied(command, &live_cfg.denied_apps) {
            return Err("command refused: it is on the denied apps list".to_string());
        }
        if elevated && live_cfg.elevated_policy == ElevatedPolicy::AlwaysRefuse {
            return Err("elevated or root action refused by policy".to_string());
        }
    }
    Ok(())
}

/// Stops the processes Rusty Muse started for the AI and the child processes
/// it can still find. A tracked PID is signalled only while Rusty Muse holds
/// its handle or its start time still matches; on Linux a descendant is
/// signalled only while its parent PID and start time still match the scan.
/// Elevated survivors stay tracked so the next press retries them.
pub fn kill_ai_processes() -> KillReport {
    kill_ai_processes_with(|entry| {
        let (survives, desc) = elevated_survives(entry.pid, entry.started);
        (!survives, desc)
    })
}

/// The kill switch with an injectable stopper for handle-less elevated
/// entries. `stop_elevated` returns `(root_stopped, surviving_descendants)`.
fn kill_ai_processes_with(
    mut stop_elevated: impl FnMut(&Tracked) -> (bool, Vec<(u32, u64)>),
) -> KillReport {
    let mut entries = match SPAWNED.lock() {
        Ok(mut list) => std::mem::take(&mut *list),
        Err(_) => return KillReport::default(),
    };
    prune(&mut entries);
    let mut report = KillReport::default();
    let mut survivors = Vec::new();
    for mut entry in entries {
        let (stopped, desc_survivors) = match entry.child.as_mut() {
            Some(child) => stop_owned_child(child, entry.started),
            None if entry.elevated || entry.started.is_some() => stop_elevated(&entry),
            None => continue,
        };
        record_tree_survivors(&mut report, &mut survivors, &desc_survivors, entry.elevated);
        if stopped {
            report.killed += 1;
            continue;
        }
        if entry.elevated {
            push_unique_pid(&mut report.elevated_pids, entry.pid);
            report.elevated_survivors = report.elevated_pids.len();
            if entry.child.is_none() && entry.started.is_none() {
                // It can never be signalled safely: report it once, then drop it.
                continue;
            }
        } else {
            push_unique_pid(&mut report.stuck_pids, entry.pid);
            report.stuck = report.stuck_pids.len();
            if entry.child.is_none() && entry.started.is_none() {
                // Reported once; an entry with neither handle nor start time
                // cannot be retried safely.
                continue;
            }
        }
        // A survivor stays tracked (with its handle or start time), so the next
        // press retries and reports it, and a later prune reaps it once it exits.
        if !survivors.iter().any(|s| s.pid == entry.pid) {
            survivors.push(entry);
        }
    }
    if !survivors.is_empty() {
        if let Ok(mut list) = SPAWNED.lock() {
            list.append(&mut survivors);
        }
    }
    log::warn!(
        "kill switch terminated {} AI-started process tree(s); {} elevated may survive ({:?}); {} stuck ({:?})",
        report.killed,
        report.elevated_survivors,
        report.elevated_pids,
        report.stuck,
        report.stuck_pids
    );
    report
}

/// `(pid, parent_pid, creation_time)` for every process a snapshot lists and
/// whose creation time can be read.
#[cfg(windows)]
fn snapshot_processes() -> Vec<(u32, u32, u64)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut pairs = Vec::new();
    // SAFETY: the snapshot handle is checked and closed; the entry is sized
    // as the API requires and only read after a successful call.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            log::warn!("could not list processes for the kill switch");
            return Vec::new();
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    pairs
        .into_iter()
        .filter_map(|(pid, parent)| Some((pid, parent, process_start_time(pid)?)))
        .collect()
}

/// Terminates `pid` through a handle, and only while its creation time still
/// equals `start`. The open handle keeps the number from being reused between
/// the check and the call.
#[cfg(windows)]
fn terminate_if_unchanged(pid: u32, start: u64) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    // SAFETY: the handle is checked before use and closed afterwards.
    unsafe {
        let access = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION;
        let Ok(process) = OpenProcess(access, false, pid) else {
            log::warn!("could not open process {pid} for the kill switch");
            return false;
        };
        let ok = process_start_time(pid) == Some(start) && TerminateProcess(process, 1).is_ok();
        let _ = CloseHandle(process);
        if !ok {
            log::warn!("kill switch did not end process {pid}");
        }
        ok
    }
}

/// Stops `pid` and its descendants. Descendants come from a process snapshot
/// and count only when created after their parent; each is ended by handle
/// while its creation time still matches the snapshot. Returns any descendant
/// `(pid, start_time)` pairs that could not be stopped.
#[cfg(windows)]
fn kill_pid_tree(pid: u32, recorded_start: Option<u64>) -> Vec<(u32, u64)> {
    let Some(root_start) = recorded_start.or_else(|| process_start_time(pid)) else {
        return Vec::new();
    };
    let procs = snapshot_processes();
    let mut surviving = Vec::new();
    for target in select_descendants(&procs, pid, root_start) {
        if let Some(&(_, _, start)) = procs.iter().find(|p| p.0 == target) {
            if !terminate_if_unchanged(target, start) && process_start_time(target) == Some(start) {
                surviving.push((target, start));
            }
        }
    }
    if process_start_time(pid) == Some(root_start) {
        let _ = terminate_if_unchanged(pid, root_start);
    }
    surviving.sort_unstable();
    surviving.dedup();
    surviving
}

/// Parent PID (field 4) and start time (field 22) from `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn parent_and_start(pid: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after) = stat.rsplit_once(')')?;
    // `after` starts at field 3 (state), so field 4 is index 1 and field 22
    // is index 19.
    let fields: Vec<&str> = after.split_whitespace().collect();
    let ppid = fields.get(1)?.parse().ok()?;
    let start = fields.get(19)?.parse().ok()?;
    Some((ppid, start))
}

/// Collects `(pid, ppid, start_time)` for every descendant of `root_pid`,
/// deepest first.
#[cfg(target_os = "linux")]
fn collect_descendants(root_pid: u32, out: &mut Vec<(u32, u32, u64)>) {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    let mut children = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == root_pid {
            continue;
        }
        if let Some((ppid, start)) = parent_and_start(pid) {
            if ppid == root_pid {
                children.push((pid, ppid, start));
            }
        }
    }
    for child in children {
        collect_descendants(child.0, out);
        out.push(child);
    }
}

/// Whether `pid` is still the descendant found by the scan: its parent PID
/// and start time must both still match, so a PID reused since the scan is
/// never signalled.
#[cfg(target_os = "linux")]
fn descendant_still_matches(pid: u32, ppid: u32, start: u64) -> bool {
    parent_and_start(pid) == Some((ppid, start))
}

#[cfg(target_os = "linux")]
fn kill_pid_tree(pid: u32, recorded_start: Option<u64>) -> Vec<(u32, u64)> {
    if recorded_start.is_some_and(|expected| process_start_time(pid) != Some(expected)) {
        return Vec::new();
    }
    let mut descendants = Vec::new();
    collect_descendants(pid, &mut descendants);
    let mut surviving = Vec::new();
    // Descendants are signalled only while they still match the scan; the
    // root is pinned by its recorded start time when known.
    let targets = descendants
        .into_iter()
        .map(|(child, ppid, start)| (child, Some((ppid, start))))
        .chain(std::iter::once((pid, None)));
    for (target, scanned) in targets {
        let still_ours = || match scanned {
            Some((ppid, start)) => descendant_still_matches(target, ppid, start),
            None => recorded_start.is_none_or(|start| process_start_time(target) == Some(start)),
        };
        if !still_ours() {
            continue;
        }
        let _ = Command::new("kill")
            .args(["-TERM", &target.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // SIGTERM may have ended it, so check again before the second signal.
        if !still_ours() {
            continue;
        }
        let _ = Command::new("kill")
            .args(["-KILL", &target.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Some((ppid, start)) = scanned {
            let deadline = Instant::now() + Duration::from_millis(50);
            while descendant_still_matches(target, ppid, start) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if descendant_still_matches(target, ppid, start) {
                surviving.push((target, start));
            }
        }
    }
    surviving.sort_unstable();
    surviving.dedup();
    surviving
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
    /// A PNG screenshot; `note` says when it was downscaled to fit the cap.
    ImagePngBase64 {
        png_base64: String,
        note: Option<String>,
    },
}

static COMP_RATE: Mutex<Option<crate::util::RateLimiter>> = Mutex::new(None);

fn check_rate_limit() -> Result<(), String> {
    let mut slot = COMP_RATE.lock().expect("computer use rate limiter lock");
    let limiter = slot.get_or_insert_with(crate::util::RateLimiter::new);
    if limiter.allow(Instant::now(), RATE_LIMIT_MAX, RATE_LIMIT_WINDOW) {
        Ok(())
    } else {
        Err("rate limit exceeded (max 30 computer use requests per minute)".to_string())
    }
}

pub fn app_matches_list(process_name: &str, list: &[String]) -> bool {
    let target = process_name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return false;
    }
    let target_stem = target.strip_suffix(".exe").unwrap_or(&target);
    list.iter().any(|entry| {
        let lower = entry.trim().to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        !lower.is_empty() && (lower == target || stem == target_stem)
    })
}

/// Text shown in the approval dialog for `computer_run_command`.
pub fn approval_summary(
    command: &str,
    args: &[String],
    cwd: Option<&str>,
    elevated: bool,
) -> String {
    const ARG_MAX_CHARS: usize = 200;
    const TOTAL_MAX_CHARS: usize = 2000;
    const HEADER_FIELD_MAX_CHARS: usize = 500;

    let command = crate::util::truncate_chars(command, HEADER_FIELD_MAX_CHARS);
    let cwd = match cwd {
        Some(dir) => crate::util::truncate_chars(dir, HEADER_FIELD_MAX_CHARS),
        None => "(inherited)".to_string(),
    };
    let elevated = if elevated { "yes" } else { "no" };
    let mut summary = format!(
        "Command: {command}\nWorking directory: {cwd}\nElevated: {elevated}\nArguments ({}):",
        args.len()
    );
    let mut length = summary.chars().count();
    let mut listed = 0usize;
    for arg in args {
        let shown = crate::util::truncate_chars(arg, ARG_MAX_CHARS);
        let line = format!("\n\"{shown}\"");
        let line_length = line.chars().count();
        if length + line_length > TOTAL_MAX_CHARS {
            break;
        }
        summary.push_str(&line);
        length += line_length;
        listed += 1;
    }
    if args.is_empty() {
        summary.push_str(" (none)");
    }
    let omitted = args.len() - listed;
    if omitted > 0 {
        summary.push_str(&format!("\n... ({omitted} more argument(s))"));
    }
    summary
}

/// Strips a leading Windows drive prefix (`C:`) from a path or command.
fn strip_windows_drive_prefix(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        &s[2..]
    } else {
        s
    }
}

/// True for Windows drive-relative paths (`C:tool`, `C:sub\tool`, `\tool`,
/// `/tool`) whose resolution depends on per-drive working directories rather
/// than `cwd`.
fn is_drive_relative_windows(p: &str) -> bool {
    let bytes = p.as_bytes();
    let drive_no_sep = bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'\\' | b'/'));
    let single_root = (p.starts_with('\\') && !p.starts_with(r"\\"))
        || (p.starts_with('/') && !p.starts_with("//"));
    drive_no_sep || single_root
}

/// Lowercase executable name of `command`, without folders, drive prefixes,
/// trailing spaces/dots, or a trailing `.exe`.
fn basename_lower(command: &str) -> String {
    let leaf = strip_windows_drive_prefix(command.trim())
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', '.'])
        .to_lowercase();
    match leaf.strip_suffix(".exe") {
        Some(stem) => stem.to_string(),
        None => leaf,
    }
}

fn looks_absolute_windows(p: &str) -> bool {
    let bytes = p.as_bytes();
    p.starts_with(r"\\")
        || p.starts_with("//")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
}

/// Audit detail for `computer_run_command`. Never contains argument text.
pub fn audit_summary(command: &str, args: &[String], elevated: bool) -> String {
    let _ = command;
    format!("{} arg(s) elevated={elevated}", args.len())
}

/// Returns `true` when the command elevates by itself (sudo, runas and the like).
pub fn implies_elevation(command: &str, args: &[String]) -> bool {
    const ELEVATORS: [&str; 6] = ["pkexec", "sudo", "su", "doas", "runas", "gsudo"];
    if ELEVATORS.contains(&basename_lower(command).as_str()) {
        return true;
    }
    // Words across all arguments, so `-Verb RunAs` is caught whether it arrives
    // as two arguments or inside one `-Command` string. Each word is lowercased,
    // loses its quote characters and its trailing `;`, `)` and `,`, so
    // `-Verb 'RunAs';` and `-Verb:"RunAs",` read as the plain spelling.
    let words: Vec<String> = args
        .iter()
        .flat_map(|arg| arg.split_whitespace())
        .map(normalise_elevation_word)
        .collect();
    words.iter().any(|word| word == "-verb:runas")
        || words
            .windows(2)
            .any(|pair| matches!(pair[0].as_str(), "-verb" | "-verb:") && pair[1] == "runas")
}

/// Lowercases `word`, drops `'` and `"`, and trims trailing `;`, `)` and `,`.
fn normalise_elevation_word(word: &str) -> String {
    let unquoted: String = word
        .chars()
        .filter(|c| !matches!(c, '\'' | '"'))
        .flat_map(char::to_lowercase)
        .collect();
    unquoted.trim_end_matches([';', ')', ',']).to_string()
}

/// Returns `true` when the command's executable is on the denied apps list.
pub fn command_is_denied(command: &str, denied: &[String]) -> bool {
    app_matches_list(&basename_lower(command), denied)
}

/// Why an elevated launch of `command` with `args` must be refused, if it
/// must. Delegates to `elevated_batch_refusal_with_env` assuming Windows with
/// no search paths (fail-closed for extensionless names).
#[cfg(test)]
pub fn elevated_batch_refusal(command: &str, args: &[String]) -> Option<&'static str> {
    elevated_batch_refusal_with_env(command, args, true, None, &[], &[])
}

/// OS- and `PATHEXT`-aware elevated batch refusal check (Q-03). Non-Windows
/// targets return `None` because they do not reparse arguments through
/// `cmd.exe`. On Windows, explicit `.bat`/`.cmd` leaves are refused when an
/// argument contains a cmd metacharacter, quote, or parenthesis; extensionless
/// leaves resolve through `cwd` and `path_dirs` with `pathext` (allowing only
/// resolved `.exe`/`.com` binaries and failing closed otherwise).
pub fn elevated_batch_refusal_with_env(
    command: &str,
    args: &[String],
    is_windows: bool,
    cwd: Option<&Path>,
    path_dirs: &[PathBuf],
    pathext: &[String],
) -> Option<&'static str> {
    const META: [char; 10] = ['&', '|', '<', '>', '^', '%', '!', '"', '(', ')'];
    const REFUSAL: &str = "elevated batch or extensionless commands cannot take arguments with cmd metacharacters (& | < > ^ % ! \" ( ))";
    if !is_windows || !args.iter().any(|arg| arg.contains(META)) {
        return None;
    }
    let trimmed = command.trim().trim_end_matches([' ', '.']);
    let leaf = strip_windows_drive_prefix(trimmed)
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if leaf.ends_with(".bat") || leaf.ends_with(".cmd") {
        return Some(REFUSAL);
    }
    if leaf.ends_with(".exe") || leaf.ends_with(".com") || leaf.ends_with(".ps1") {
        return None;
    }
    if is_drive_relative_windows(trimmed) {
        return Some(REFUSAL);
    }

    let default_exts = [".com", ".exe", ".bat", ".cmd"];
    let exts: Vec<String> = if pathext.is_empty() {
        default_exts.iter().map(|s| s.to_string()).collect()
    } else {
        pathext
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };

    let find_first = || -> Option<String> {
        if command.contains(['/', '\\']) {
            let base = if looks_absolute_windows(trimmed) {
                PathBuf::from(trimmed)
            } else {
                let dir = cwd?;
                let mut joined = dir.to_path_buf();
                for part in trimmed.split(['/', '\\']) {
                    if !part.is_empty() && part != "." {
                        joined.push(part);
                    }
                }
                joined
            };
            let base_str = base.to_string_lossy();
            for ext in &exts {
                let candidate = PathBuf::from(format!("{base_str}{ext}"));
                if candidate.is_file() {
                    return Some(ext.clone());
                }
            }
            return None;
        }
        let search_dirs = cwd
            .into_iter()
            .chain(path_dirs.iter().map(PathBuf::as_path));
        for dir in search_dirs {
            for ext in &exts {
                let candidate = dir.join(format!("{leaf}{ext}"));
                if candidate.is_file() {
                    return Some(ext.clone());
                }
            }
        }
        None
    };

    match find_first().as_deref() {
        Some(".exe") | Some(".com") => None,
        _ => Some(REFUSAL),
    }
}

fn elevated_batch_refusal_for_os(
    command: &str,
    args: &[String],
    is_windows: bool,
    cwd: Option<&str>,
) -> Option<&'static str> {
    let cwd_buf = cwd
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|val| std::env::split_paths(&val).collect())
        .unwrap_or_default();
    let pathext: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    elevated_batch_refusal_with_env(
        command,
        args,
        is_windows,
        cwd_buf.as_deref(),
        &path_dirs,
        &pathext,
    )
}

/// Quotes `s` as one PowerShell single-quoted literal. PowerShell treats the
/// ASCII apostrophe and the four Unicode single quotes alike, so each is doubled.
#[cfg(any(windows, test))]
pub fn ps_single_quote(s: &str) -> String {
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('\'');
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// Builds one Windows command line that `CommandLineToArgvW` splits back into
/// `args`, using the MSVC rules: an argument that is empty or holds a space,
/// tab, newline, vertical tab or `"` is wrapped in quotes; inside the quotes a
/// run of n backslashes becomes 2n+1 before a `"` (which is then literal), 2n
/// before the closing quote, and stays n anywhere else.
#[cfg(any(windows, test))]
pub fn windows_cmdline_quote(args: &[String]) -> String {
    let quoted: Vec<String> = args.iter().map(|arg| quote_windows_arg(arg)).collect();
    quoted.join(" ")
}

#[cfg(any(windows, test))]
fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.contains([' ', '\t', '\n', '\u{0B}', '"']);
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Returns `true` when the kill-switch 30-minute trust cooldown is active.
pub fn is_trust_cooldown_active(cfg: &ComputerUseConfig, now: u64) -> bool {
    cfg.trust_cooldown_until.is_some_and(|until| now < until)
}

/// Returns `true` when general `TrustedChat` level is active, unexpired, and
/// not suppressed by the kill-switch cooldown.
pub fn is_general_trust_active(cfg: &ComputerUseConfig, now: u64) -> bool {
    if cfg.level != ComputerUseLevel::TrustedChat || is_trust_cooldown_active(cfg, now) {
        return false;
    }
    cfg.trusted_expires_at.is_none_or(|exp| now < exp)
}

/// Whether an action may skip per-action approval for this request. Trust is
/// only ever granted at the `TrustedChat` level and never during the
/// kill-switch cooldown, whatever token the request presented.
pub fn effective_trust(cfg: &ComputerUseConfig, auth: &AuthContext, now: u64) -> bool {
    cfg.level == ComputerUseLevel::TrustedChat
        && !is_trust_cooldown_active(cfg, now)
        && (auth.trusted_active || is_general_trust_active(cfg, now))
}

/// Check run right before input is injected, after any approval dialog closed.
/// Input goes only to a known foreground window owned by another process, and
/// never while a Rusty Muse approval or kill switch dialog is open.
pub fn pre_inject_check(
    fg: Option<&ForegroundApp>,
    gated_pid: Option<u32>,
    denied: &[String],
    own_pid: u32,
    modal_open: bool,
) -> Result<(), &'static str> {
    let Some(app) = fg else {
        return Err("input refused: the foreground window is unknown");
    };
    let Some(pid) = app.pid else {
        return Err("input refused: the foreground window is unknown");
    };
    if pid == own_pid {
        return Err("input aimed at Rusty Muse itself is refused");
    }
    if modal_open {
        return Err("input refused while a Rusty Muse approval or kill switch dialog is open");
    }
    if gated_pid != Some(pid) {
        return Err("input refused: the foreground app changed after the approval");
    }
    if app_matches_list(&app.process_name, denied) {
        return Err("input refused: the foreground app is on the denylist");
    }
    Ok(())
}

/// Re-checks foreground window elevation against the live `elevated_policy`
/// right before input is injected.
pub(crate) fn check_post_approval_foreground_elevation(
    fg: Option<&ForegroundApp>,
    policy: ElevatedPolicy,
) -> Result<(), &'static str> {
    if fg.is_some_and(|app| app.elevated) && policy == ElevatedPolicy::AlwaysRefuse {
        return Err("input refused: elevated foreground window is refused by policy");
    }
    Ok(())
}

/// Runs the post-approval foreground/denylist check using the live denylist
/// so a denylist entry added while the approval dialog was open still blocks
/// the action.
fn post_approval_denied_check(
    fg: Option<&ForegroundApp>,
    gated_pid: Option<u32>,
    _snapshot_denied: &[String],
    live_denied: impl FnOnce() -> Vec<String>,
    own_pid: u32,
    modal_open: bool,
) -> Result<(), &'static str> {
    let denied = live_denied();
    pre_inject_check(fg, gated_pid, &denied, own_pid, modal_open)
}

/// Held from the last foreground check until input injection finishes.
/// `own_ui::dialog_guard` takes it before counting a new dialog, so no
/// approval or kill switch dialog can open between the check and the input.
pub(crate) static INPUT_LOCK: Mutex<()> = Mutex::new(());

/// Reads the live denylist BEFORE taking `INPUT_LOCK` (avoiding lock nesting
/// with `AppCore.config`), then re-reads the foreground window under
/// `INPUT_LOCK`, runs `post_approval_denied_check`, and calls `inject`.
fn inject_guarded<T>(
    action: &str,
    gated_pid: Option<u32>,
    snapshot_denied: &[String],
    epoch_before: u64,
    live_cfg: &dyn Fn() -> ComputerUseConfig,
    inject: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    // Read live config BEFORE taking INPUT_LOCK so we never nest config + input locks.
    let fresh_cfg = live_cfg();
    if let Err(reason) =
        verify_post_approval_computer_policy(&fresh_cfg, true, None, epoch_before, kill_epoch())
    {
        audit::record("computer_use", action, "denied", "policy", &reason);
        return Err(reason);
    }
    let elevated_policy_now = fresh_cfg.elevated_policy;
    let denied_now = fresh_cfg.denied_apps;
    let _lock = INPUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fg = backend_foreground_app().ok();
    let own_pid = std::process::id();
    let check = post_approval_denied_check(
        fg.as_ref(),
        gated_pid,
        snapshot_denied,
        || denied_now,
        own_pid,
        crate::own_ui::modal_open(),
    );
    let elev = check_post_approval_foreground_elevation(fg.as_ref(), elevated_policy_now);
    let check = check.and(elev);
    if let Err(reason) = check {
        let app_label = fg
            .as_ref()
            .map(|app| app.process_name.as_str())
            .unwrap_or("unknown");
        audit::record("computer_use", action, "denied", app_label, reason);
        return Err(reason.to_string());
    }
    inject()
}

/// Pure gating decision for any computer-use action (mouse, keyboard, command).
pub fn decide_action_gate_with_policy(
    cfg: &ComputerUseConfig,
    fg: Option<&ForegroundApp>,
    action_is_elevated: bool,
    trusted_active: bool,
    own_pid: u32,
    modal_open: bool,
) -> ActionGate {
    // AI input must never reach Rusty Muse's own windows, and nothing may be
    // typed or clicked while an approval or kill switch dialog is open.
    if fg.and_then(|app| app.pid) == Some(own_pid) {
        return ActionGate::Refuse("input aimed at Rusty Muse itself is refused");
    }
    if modal_open {
        return ActionGate::Refuse(
            "input refused while a Rusty Muse approval or kill switch dialog is open",
        );
    }
    match cfg.level {
        ComputerUseLevel::Off => return ActionGate::Refuse("computer use is disabled"),
        ComputerUseLevel::ObserveOnly => {
            return ActionGate::Refuse("input actions are disabled in observe-only mode");
        }
        ComputerUseLevel::AskEveryAction
        | ComputerUseLevel::TrustedAllowlist
        | ComputerUseLevel::TrustedChat => {}
    }

    if let Some(app) = fg {
        if app_matches_list(&app.process_name, &cfg.denied_apps) {
            return ActionGate::Refuse("foreground app is in user denylist");
        }
    }

    let elevated = action_is_elevated || fg.is_some_and(|app| app.elevated);
    if elevated {
        match cfg.elevated_policy {
            ElevatedPolicy::AlwaysRefuse => {
                return ActionGate::Refuse("elevated or root action refused by policy");
            }
            ElevatedPolicy::Ask => {
                return ActionGate::Prompt;
            }
            ElevatedPolicy::AlwaysAllow => {}
        }
    }

    if trusted_active {
        return ActionGate::Proceed;
    }

    match cfg.level {
        ComputerUseLevel::TrustedAllowlist => match fg {
            Some(app) if app_matches_list(&app.process_name, &cfg.allowed_apps) => {
                ActionGate::Proceed
            }
            _ => ActionGate::Prompt,
        },
        ComputerUseLevel::TrustedChat => {
            // General TrustedChat expired or in cooldown: fall back to asking.
            ActionGate::Prompt
        }
        ComputerUseLevel::AskEveryAction => ActionGate::Prompt,
        ComputerUseLevel::Off | ComputerUseLevel::ObserveOnly => {
            ActionGate::Refuse("computer use is disabled")
        }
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
        ComputerUseLevel::AskEveryAction
            | ComputerUseLevel::TrustedAllowlist
            | ComputerUseLevel::TrustedChat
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
        tools.push(json!({
            "name": "computer_run_command",
            "description": "Launch a process or command whose PID tree is tracked so the Kill Switch can stop the processes Rusty Muse started for the AI and the child processes it can still find. Allowed while Rusty Muse is in front; refused while an approval or kill switch dialog is open. Elevated execution respects elevated_policy (Ask by default).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "elevated": { "type": "boolean", "default": false },
                    "cwd": { "type": "string" }
                },
                "required": ["command"],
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
            | "computer_run_command"
    )
}

fn gate_input(
    action: &str,
    summary: &str,
    cfg: &ComputerUseConfig,
    auth: &AuthContext,
    action_is_elevated: bool,
) -> Result<ForegroundApp, String> {
    let fg = backend_foreground_app().ok();
    let app_label = fg
        .as_ref()
        .map(|app| app.process_name.as_str())
        .unwrap_or("unknown");
    let chat_tag = auth.chat_label.as_deref().unwrap_or("main");
    let now = config::now_epoch_secs();
    let trusted_active = effective_trust(cfg, auth, now);
    match decide_action_gate_with_policy(
        cfg,
        fg.as_ref(),
        action_is_elevated,
        trusted_active,
        std::process::id(),
        crate::own_ui::modal_open(),
    ) {
        ActionGate::Refuse(reason) => {
            audit::record(
                "computer_use",
                action,
                "denied",
                app_label,
                &format!("chat={chat_tag} elevated={action_is_elevated} {reason}"),
            );
            Err(reason.to_string())
        }
        ActionGate::Prompt => {
            let elev_note = if action_is_elevated || fg.as_ref().is_some_and(|a| a.elevated) {
                "YES (elevated / admin)"
            } else {
                "no"
            };
            let detail = format!(
                "Action: {action}\nChat: {chat_tag}\nTarget app: {app_label}\nElevated: {elev_note}\nDetails: {summary}\n\nApprove this action?"
            );
            let epoch = kill_epoch();
            let outcome = dialogs::ask_bridge_approval(
                "Rusty Muse computer use approval",
                "Allow local computer action?",
                &detail,
            );
            if outcome != dialogs::ApprovalOutcome::Approved {
                let reason = dialogs::approval_audit_reason(outcome);
                audit::record(
                    "computer_use",
                    action,
                    "denied",
                    app_label,
                    &format!("chat={chat_tag} {reason}"),
                );
                if matches!(
                    outcome,
                    dialogs::ApprovalOutcome::TimedOut | dialogs::ApprovalOutcome::Busy
                ) {
                    return Err(reason.to_string());
                }
                return Err("user denied computer use action".to_string());
            }
            if !approval_still_valid(epoch, kill_epoch()) {
                audit::record(
                    "computer_use",
                    action,
                    "denied",
                    app_label,
                    &format!("chat={chat_tag} kill switch ran while approval was pending"),
                );
                return Err("approval voided by the kill switch".to_string());
            }
            Ok(fg.unwrap_or(ForegroundApp {
                process_name: "unknown".to_string(),
                elevated: action_is_elevated,
                pid: None,
            }))
        }
        ActionGate::Proceed => Ok(fg.unwrap_or(ForegroundApp {
            process_name: "trusted".to_string(),
            elevated: action_is_elevated,
            pid: None,
        })),
    }
}

/// Pure gating decision for `computer_run_command`. Allows launching a
/// command while Rusty Muse's own chat window is foreground, while still
/// refusing during open approval or kill switch dialogs and enforcing level,
/// denylist, elevated policy, Trusted chat, and allowlist rules.
pub fn decide_run_command_gate(
    cfg: &ComputerUseConfig,
    command: &str,
    fg: Option<&ForegroundApp>,
    action_is_elevated: bool,
    trusted_active: bool,
    own_pid: u32,
    modal_open: bool,
) -> ActionGate {
    let _ = (fg, own_pid);
    if modal_open {
        return ActionGate::Refuse(
            "command refused while a Rusty Muse approval or kill switch dialog is open",
        );
    }
    match cfg.level {
        ComputerUseLevel::Off => return ActionGate::Refuse("computer use is disabled"),
        ComputerUseLevel::ObserveOnly => {
            return ActionGate::Refuse("input actions are disabled in observe-only mode");
        }
        ComputerUseLevel::AskEveryAction
        | ComputerUseLevel::TrustedAllowlist
        | ComputerUseLevel::TrustedChat => {}
    }
    if command_is_denied(command, &cfg.denied_apps) {
        return ActionGate::Refuse("command refused: it is on the denied apps list");
    }
    if action_is_elevated {
        match cfg.elevated_policy {
            ElevatedPolicy::AlwaysRefuse => {
                return ActionGate::Refuse("elevated or root action refused by policy");
            }
            ElevatedPolicy::Ask => {
                return ActionGate::Prompt;
            }
            ElevatedPolicy::AlwaysAllow => {}
        }
    }
    if trusted_active {
        return ActionGate::Proceed;
    }
    match cfg.level {
        ComputerUseLevel::TrustedAllowlist => {
            if app_matches_list(&basename_lower(command), &cfg.allowed_apps) {
                ActionGate::Proceed
            } else {
                ActionGate::Prompt
            }
        }
        ComputerUseLevel::TrustedChat | ComputerUseLevel::AskEveryAction => ActionGate::Prompt,
        ComputerUseLevel::Off | ComputerUseLevel::ObserveOnly => {
            ActionGate::Refuse("computer use is disabled")
        }
    }
}

fn gate_command(
    command: &str,
    summary: &str,
    cfg: &ComputerUseConfig,
    auth: &AuthContext,
    action_is_elevated: bool,
) -> Result<(), String> {
    let fg = backend_foreground_app().ok();
    let chat_tag = auth.chat_label.as_deref().unwrap_or("main");
    let now = config::now_epoch_secs();
    let trusted_active = effective_trust(cfg, auth, now);
    match decide_run_command_gate(
        cfg,
        command,
        fg.as_ref(),
        action_is_elevated,
        trusted_active,
        std::process::id(),
        crate::own_ui::modal_open(),
    ) {
        ActionGate::Refuse(reason) => {
            audit::record(
                "computer_use",
                "computer_run_command",
                "denied",
                command,
                &format!("chat={chat_tag} elevated={action_is_elevated} {reason}"),
            );
            Err(reason.to_string())
        }
        ActionGate::Prompt => {
            let elev_note = if action_is_elevated {
                "YES (elevated / admin)"
            } else {
                "no"
            };
            let detail = format!(
                "Action: computer_run_command\nChat: {chat_tag}\nCommand: {command}\nElevated: {elev_note}\nDetails: {summary}\n\nApprove this action?"
            );
            let epoch = kill_epoch();
            let outcome = dialogs::ask_bridge_approval(
                "Rusty Muse computer use approval",
                "Allow local computer action?",
                &detail,
            );
            if outcome != dialogs::ApprovalOutcome::Approved {
                let reason = dialogs::approval_audit_reason(outcome);
                audit::record(
                    "computer_use",
                    "computer_run_command",
                    "denied",
                    command,
                    &format!("chat={chat_tag} {reason}"),
                );
                if matches!(
                    outcome,
                    dialogs::ApprovalOutcome::TimedOut | dialogs::ApprovalOutcome::Busy
                ) {
                    return Err(reason.to_string());
                }
                return Err("user denied computer use action".to_string());
            }
            if !approval_still_valid(epoch, kill_epoch()) {
                audit::record(
                    "computer_use",
                    "computer_run_command",
                    "denied",
                    command,
                    &format!("chat={chat_tag} kill switch ran while approval was pending"),
                );
                return Err("approval voided by the kill switch".to_string());
            }
            Ok(())
        }
        ActionGate::Proceed => Ok(()),
    }
}

const SCREENSHOT_REFUSED: &str =
    "screenshot refused while a Rusty Muse settings, update or approval window is open";

pub fn call_tool_with_live_config(
    name: &str,
    args: &Value,
    cfg: &ComputerUseConfig,
    auth: &AuthContext,
    live_cfg: &dyn Fn() -> ComputerUseConfig,
) -> Result<ToolOutput, String> {
    let epoch_before = kill_epoch();
    if cfg.level == ComputerUseLevel::Off {
        audit::record("computer_use", name, "denied", "", "computer use is off");
        return Err("computer use is disabled".to_string());
    }
    if let Err(reason) = check_rate_limit() {
        audit::record("computer_use", name, "rejected", "", &reason);
        return Err(reason);
    }

    match name {
        "computer_screenshot" if !crate::own_ui::screenshot_allowed_now() => {
            audit::record(
                "computer_use",
                "computer_screenshot",
                "denied",
                "screen",
                SCREENSHOT_REFUSED,
            );
            Err(SCREENSHOT_REFUSED.to_string())
        }
        "computer_screenshot" => match backend_capture_png() {
            Ok((png, factor)) => {
                let encoded = crate::util::base64_encode(&png);
                audit::record(
                    "computer_use",
                    "computer_screenshot",
                    "allowed",
                    "screen",
                    &format!("{} bytes png, scale 1/{factor}", png.len()),
                );
                let note = (factor > 1).then(|| format!("scaled 1/{factor}"));
                Ok(ToolOutput::ImagePngBase64 {
                    png_base64: encoded,
                    note,
                })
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
            let fg = gate_input(
                "computer_mouse_move",
                &format!("move to ({x}, {y})"),
                cfg,
                auth,
                false,
            )?;
            let mv = || backend_mouse_move(x, y);
            inject_guarded(
                "computer_mouse_move",
                fg.pid,
                &cfg.denied_apps,
                epoch_before,
                live_cfg,
                mv,
            )?;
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
                auth,
                false,
            )?;
            let click = || backend_mouse_click(x, y, button, double);
            inject_guarded(
                "computer_mouse_click",
                fg.pid,
                &cfg.denied_apps,
                epoch_before,
                live_cfg,
                click,
            )?;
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
                auth,
                false,
            )?;
            let scroll = || backend_mouse_scroll(delta);
            inject_guarded(
                "computer_mouse_scroll",
                fg.pid,
                &cfg.denied_apps,
                epoch_before,
                live_cfg,
                scroll,
            )?;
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
            let fg = gate_input(
                "computer_type_text",
                &format!("type {count} char(s)"),
                cfg,
                auth,
                false,
            )?;
            let typed = || backend_type_text(text);
            inject_guarded(
                "computer_type_text",
                fg.pid,
                &cfg.denied_apps,
                epoch_before,
                live_cfg,
                typed,
            )?;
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
            let fg = gate_input(
                "computer_key_press",
                &format!("key combo: {combo}"),
                cfg,
                auth,
                false,
            )?;
            let press = || backend_key_press(combo);
            inject_guarded(
                "computer_key_press",
                fg.pid,
                &cfg.denied_apps,
                epoch_before,
                live_cfg,
                press,
            )?;
            audit::record(
                "computer_use",
                "computer_key_press",
                "allowed",
                &fg.process_name,
                combo,
            );
            Ok(ToolOutput::Text(format!("pressed {combo}")))
        }
        "computer_run_command" => {
            let command = args
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing command".to_string())?;
            let cmd_args = parse_command_args(args.get("args"))?;
            let requested = args
                .get("elevated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let elevated = requested || implies_elevation(command, &cmd_args);
            let cwd = args.get("cwd").and_then(Value::as_str);
            if command_is_denied(command, &cfg.denied_apps) {
                audit::record(
                    "computer_use",
                    "computer_run_command",
                    "denied",
                    command,
                    "command is on the denied apps list",
                );
                return Err("command refused: it is on the denied apps list".to_string());
            }
            let refusal = if elevated {
                elevated_batch_refusal_for_os(command, &cmd_args, cfg!(windows), cwd)
            } else {
                None
            };
            if let Some(reason) = refusal {
                audit::record(
                    "computer_use",
                    "computer_run_command",
                    "denied",
                    command,
                    reason,
                );
                return Err(reason.to_string());
            }
            let summary = approval_summary(command, &cmd_args, cwd, elevated);
            gate_command(command, &summary, cfg, auth, elevated)?;
            if let Err(reason) = verify_post_approval_computer_policy(
                &live_cfg(),
                true,
                Some((command, elevated)),
                epoch_before,
                kill_epoch(),
            ) {
                audit::record(
                    "computer_use",
                    "computer_run_command",
                    "denied",
                    command,
                    &reason,
                );
                return Err(reason);
            }
            let pid = spawn_tracked_command(command, &cmd_args, elevated, cwd)?;
            // Never log command arguments (could contain secrets).
            audit::record(
                "computer_use",
                "computer_run_command",
                "allowed",
                command,
                &format!(
                    "pid={pid:?} {}",
                    audit_summary(command, &cmd_args, elevated)
                ),
            );
            Ok(ToolOutput::Text(
                json!({ "command": command, "pid": pid, "elevated": elevated }).to_string(),
            ))
        }
        _ => Err(format!("unknown computer use tool: {name}")),
    }
}

/// Parses `args` for `computer_run_command`, rejecting non-array or non-string values.
pub(crate) fn parse_command_args(raw: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = value.as_array() else {
        return Err("args must be an array of strings".to_string());
    };
    let mut parsed = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(text) = item.as_str() else {
            return Err("args must be an array of strings".to_string());
        };
        parsed.push(text.to_string());
    }
    Ok(parsed)
}

fn spawn_tracked_command(
    command: &str,
    args: &[String],
    elevated: bool,
    cwd: Option<&str>,
) -> Result<Option<u32>, String> {
    let spawn_epoch = kill_epoch();
    if elevated {
        #[cfg(windows)]
        {
            let arg_list = if args.is_empty() {
                String::new()
            } else {
                // One command line, quoted for CommandLineToArgvW, so the child
                // sees the exact arguments. An array would be joined with bare
                // spaces and split again on every space inside an argument.
                let cmdline = windows_cmdline_quote(args);
                format!(" -ArgumentList {}", ps_single_quote(&cmdline))
            };
            let wd = cwd
                .map(|d| format!(" -WorkingDirectory {}", ps_single_quote(d)))
                .unwrap_or_default();
            let script = format!(
                "$p = Start-Process -FilePath {}{} {} -Verb RunAs -PassThru; if ($p) {{ $p.Id }}",
                ps_single_quote(command),
                arg_list,
                wd
            );
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let output = Command::new("powershell.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-NoProfile", "-Command", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| format!("failed to launch elevated command: {e}"))?;
            if !output.status.success() {
                return Err("elevated launch cancelled or failed".to_string());
            }
            let pid = String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u32>()
                .ok();
            if let Some(p) = pid {
                // Start-Process returns only a PID, so the start time is what
                // tells this process apart from a later one with the same PID.
                track(Tracked {
                    child: None,
                    pid: p,
                    elevated: true,
                    started: process_start_time(p),
                });
            }
            if should_abort_spawned_after_kill(spawn_epoch, kill_epoch()) {
                return Err(abort_spawned_after_kill(command));
            }
            return Ok(pid);
        }
        #[cfg(target_os = "linux")]
        {
            let mut cmd = Command::new("pkexec");
            cmd.arg(command).args(args);
            if let Some(dir) = cwd {
                cmd.current_dir(dir);
            }
            let child = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("failed to launch elevated command via pkexec: {e}"))?;
            let pid = child.id();
            // pkexec is our direct child but setuid root, so stopping it may fail.
            track(Tracked {
                child: Some(child),
                pid,
                elevated: true,
                started: process_start_time(pid),
            });
            if should_abort_spawned_after_kill(spawn_epoch, kill_epoch()) {
                return Err(abort_spawned_after_kill(command));
            }
            return Ok(Some(pid));
        }
    }

    let mut cmd = Command::new(command);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to launch {command}: {e}"))?;
    let pid = child.id();
    track(Tracked {
        child: Some(child),
        pid,
        elevated: false,
        started: process_start_time(pid),
    });
    if should_abort_spawned_after_kill(spawn_epoch, kill_epoch()) {
        return Err(abort_spawned_after_kill(command));
    }
    Ok(Some(pid))
}

#[cfg(windows)]
fn backend_capture_png() -> Result<(Vec<u8>, u32), String> {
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
fn backend_capture_png() -> Result<(Vec<u8>, u32), String> {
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

/// Largest encoded screenshot PNG, in bytes.
pub const SCREENSHOT_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Smallest integer downscale factor that keeps the PNG of a `width` x
/// `height` capture within `max_bytes`, measured by `png_size_bound`.
pub fn screenshot_scale(width: u32, height: u32, max_bytes: usize) -> u32 {
    let longest = width.max(height).max(1);
    let mut factor = 1;
    while factor < longest {
        let w = width.div_ceil(factor);
        let h = height.div_ceil(factor);
        if png_size_bound(w, h) <= max_bytes {
            break;
        }
        factor += 1;
    }
    factor
}

/// Upper bound on the size of the PNG `encode_rgba_png` writes for a
/// `width` x `height` image: the filtered rows, five bytes per stored
/// DEFLATE block, and the signature, chunk, zlib and Adler-32 overhead.
pub fn png_size_bound(width: u32, height: u32) -> usize {
    let raw = (width as usize * 4 + 1) * height as usize;
    let blocks = raw.div_ceil(65_535).max(1);
    // Signature 8, IHDR chunk 25, IDAT length, type and CRC 12, zlib header 2,
    // Adler-32 4, IEND chunk 12.
    8 + 25 + 12 + 2 + 5 * blocks + raw + 4 + 12
}

/// Nearest-neighbour downscale of a tightly packed RGBA buffer by `factor`,
/// giving `width.div_ceil(factor)` x `height.div_ceil(factor)` pixels.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn downscale_rgba(width: u32, height: u32, rgba: &[u8], factor: u32) -> (u32, u32, Vec<u8>) {
    let factor = factor.max(1);
    let out_w = width.div_ceil(factor);
    let out_h = height.div_ceil(factor);
    let stride = width as usize * 4;
    let mut out = Vec::with_capacity(out_w as usize * out_h as usize * 4);
    for y in 0..out_h as usize {
        let row = y * factor as usize * stride;
        for x in 0..out_w as usize {
            let start = row + x * factor as usize * 4;
            out.extend_from_slice(&rgba[start..start + 4]);
        }
    }
    (out_w, out_h, out)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TrustedChatSession;

    #[test]
    fn levels_expose_expected_tools() {
        assert!(tool_definitions(ComputerUseLevel::Off).is_empty());
        assert_eq!(tool_definitions(ComputerUseLevel::ObserveOnly).len(), 1);
        assert_eq!(tool_definitions(ComputerUseLevel::AskEveryAction).len(), 7);
        assert_eq!(
            tool_definitions(ComputerUseLevel::TrustedAllowlist).len(),
            7
        );
        assert_eq!(tool_definitions(ComputerUseLevel::TrustedChat).len(), 7);
    }

    #[test]
    fn trusted_chat_denylist_elevated_policy_and_cooldown() {
        let normal = ForegroundApp {
            process_name: "Notepad.exe".to_string(),
            elevated: false,
            pid: None,
        };
        let blocked = ForegroundApp {
            process_name: "KeePass.exe".to_string(),
            elevated: false,
            pid: None,
        };
        let admin = ForegroundApp {
            process_name: "powershell.exe".to_string(),
            elevated: true,
            pid: None,
        };

        let mut cfg = ComputerUseConfig {
            level: ComputerUseLevel::TrustedChat,
            denied_apps: vec!["keepass".to_string()],
            elevated_policy: ElevatedPolicy::Ask,
            trusted_expires_at: Some(2000),
            ..ComputerUseConfig::default()
        };
        assert!(is_general_trust_active(&cfg, 1500));
        assert!(!is_general_trust_active(&cfg, 2000));
        assert!(matches!(
            decide_action_gate_with_policy(&cfg, Some(&normal), false, true, own(), false),
            ActionGate::Proceed
        ));
        assert!(matches!(
            decide_action_gate_with_policy(&cfg, Some(&blocked), false, true, own(), false),
            ActionGate::Refuse(_)
        ));
        assert!(matches!(
            decide_action_gate_with_policy(&cfg, Some(&admin), true, true, own(), false),
            ActionGate::Prompt
        ));

        cfg.elevated_policy = ElevatedPolicy::AlwaysRefuse;
        assert!(matches!(
            decide_action_gate_with_policy(&cfg, Some(&admin), true, true, own(), false),
            ActionGate::Refuse(_)
        ));

        cfg.elevated_policy = ElevatedPolicy::AlwaysAllow;
        assert!(matches!(
            decide_action_gate_with_policy(&cfg, Some(&admin), true, true, own(), false),
            ActionGate::Proceed
        ));

        // 30-minute cooldown overrides both general trust and session tokens.
        cfg.trust_cooldown_until = Some(5000);
        assert!(!is_general_trust_active(&cfg, 1500));
        let session = TrustedChatSession {
            id: "s1".to_string(),
            label: "Side chat".to_string(),
            token: "tok".to_string(),
            expiry: config::TrustedExpiry::Forever,
            created_at_epoch: 100,
            expires_at_epoch: None,
        };
        cfg.trusted_chats.push(session);
        let full = config::Config {
            computer_use: cfg,
            ..config::Config::default()
        };
        assert_eq!(
            crate::mcp_server::authenticate_token(Some("tok"), MAIN_TOKEN, &full, 1500),
            Err("trust_cooldown_active")
        );
        let after = crate::mcp_server::authenticate_token(Some("tok"), MAIN_TOKEN, &full, 5000)
            .expect("unexpired forever session after cooldown");
        assert!(after.trusted_active);
    }

    const MAIN_TOKEN: &str = "main-bearer-token-for-tests";

    /// PID of this test process, which plays Rusty Muse in gate tests.
    fn own() -> u32 {
        std::process::id()
    }

    fn app_with_pid(pid: Option<u32>) -> ForegroundApp {
        ForegroundApp {
            process_name: "notepad.exe".to_string(),
            elevated: false,
            pid,
        }
    }

    fn trusted_chat_always_allow() -> ComputerUseConfig {
        ComputerUseConfig {
            level: ComputerUseLevel::TrustedChat,
            elevated_policy: ElevatedPolicy::AlwaysAllow,
            ..ComputerUseConfig::default()
        }
    }

    // A-03 regression: input aimed at Rusty Muse's own window is refused.
    /// **Validates: Requirements 4.2, 4.6**
    #[test]
    fn input_aimed_at_own_window_is_refused() {
        let cfg = trusted_chat_always_allow();
        let app = app_with_pid(Some(own()));
        let gate = decide_action_gate_with_policy(&cfg, Some(&app), false, true, own(), false);
        assert!(matches!(gate, ActionGate::Refuse(_)), "got {gate:?}");
    }

    // beta.9: computer_run_command must work while Rusty Muse's chat window is
    // foreground, while still honouring elevated policy and Trusted chat.
    #[test]
    fn run_command_is_allowed_while_rusty_muse_chat_window_is_foreground() {
        let own_fg = app_with_pid(Some(own()));
        let trusted = ComputerUseConfig {
            level: ComputerUseLevel::TrustedChat,
            elevated_policy: ElevatedPolicy::Ask,
            ..ComputerUseConfig::default()
        };
        assert_eq!(
            decide_run_command_gate(
                &trusted,
                "cmd.exe",
                Some(&own_fg),
                false,
                true,
                own(),
                false
            ),
            ActionGate::Proceed
        );
        assert_eq!(
            decide_run_command_gate(&trusted, "cmd.exe", Some(&own_fg), true, true, own(), false),
            ActionGate::Prompt
        );

        let ask = ComputerUseConfig {
            level: ComputerUseLevel::AskEveryAction,
            elevated_policy: ElevatedPolicy::Ask,
            ..ComputerUseConfig::default()
        };
        assert_eq!(
            decide_run_command_gate(&ask, "cmd.exe", Some(&own_fg), false, false, own(), false),
            ActionGate::Prompt
        );

        let refuse_elev = ComputerUseConfig {
            level: ComputerUseLevel::TrustedChat,
            elevated_policy: ElevatedPolicy::AlwaysRefuse,
            ..ComputerUseConfig::default()
        };
        assert!(matches!(
            decide_run_command_gate(
                &refuse_elev,
                "cmd.exe",
                Some(&own_fg),
                true,
                true,
                own(),
                false
            ),
            ActionGate::Refuse(_)
        ));

        let allow_elev = trusted_chat_always_allow();
        assert_eq!(
            decide_run_command_gate(
                &allow_elev,
                "cmd.exe",
                Some(&own_fg),
                true,
                true,
                own(),
                false
            ),
            ActionGate::Proceed
        );
    }

    // beta.9: modal dialogs, denylist, levels, and input guards remain strict.
    #[test]
    fn run_command_keeps_modal_denylist_level_and_input_guards_unchanged() {
        let own_fg = app_with_pid(Some(own()));
        let trusted = trusted_chat_always_allow();
        assert!(matches!(
            decide_run_command_gate(&trusted, "cmd.exe", Some(&own_fg), false, true, own(), true),
            ActionGate::Refuse(_)
        ));

        let denied_cfg = ComputerUseConfig {
            level: ComputerUseLevel::TrustedChat,
            elevated_policy: ElevatedPolicy::AlwaysAllow,
            denied_apps: strings(&["cmd.exe"]),
            ..ComputerUseConfig::default()
        };
        assert!(matches!(
            decide_run_command_gate(
                &denied_cfg,
                "cmd.exe",
                Some(&own_fg),
                false,
                true,
                own(),
                false
            ),
            ActionGate::Refuse(_)
        ));

        for level in [ComputerUseLevel::Off, ComputerUseLevel::ObserveOnly] {
            let cfg = ComputerUseConfig {
                level,
                elevated_policy: ElevatedPolicy::AlwaysAllow,
                ..ComputerUseConfig::default()
            };
            assert!(matches!(
                decide_run_command_gate(&cfg, "cmd.exe", Some(&own_fg), false, true, own(), false),
                ActionGate::Refuse(_)
            ));
        }

        // Expired or cooldown Trusted chat falls back to Prompt.
        assert_eq!(
            decide_run_command_gate(
                &trusted,
                "cmd.exe",
                Some(&own_fg),
                false,
                false,
                own(),
                false
            ),
            ActionGate::Prompt
        );

        // Mouse/keyboard/typing guards remain strictly unchanged.
        assert_eq!(
            decide_action_gate_with_policy(&trusted, Some(&own_fg), false, true, own(), false),
            ActionGate::Refuse("input aimed at Rusty Muse itself is refused")
        );
        assert_eq!(
            pre_inject_check(Some(&own_fg), Some(own()), &[], own(), false),
            Err("input aimed at Rusty Muse itself is refused")
        );
    }

    // A-03 regression: no AI input reaches any app while an approval dialog is open.
    /// **Validates: Requirements 4.3**
    #[test]
    fn input_while_modal_dialog_is_open_is_refused() {
        let cfg = trusted_chat_always_allow();
        let app = app_with_pid(Some(own().wrapping_add(1)));
        let gate = decide_action_gate_with_policy(&cfg, Some(&app), false, true, own(), true);
        assert!(matches!(gate, ActionGate::Refuse(_)), "got {gate:?}");
    }

    // Feature: beta5-audit-fixes, Property 4: Input aimed at Rusty Muse is always refused
    /// **Validates: Requirements 4.2, 4.3, 4.6**
    #[test]
    fn input_aimed_at_rusty_muse_is_always_refused() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const APPS: [&str; 5] = ["notepad.exe", "Code.exe", "bash", "muse.exe", "KeePass"];
        const LEVELS: [ComputerUseLevel; 5] = [
            ComputerUseLevel::Off,
            ComputerUseLevel::ObserveOnly,
            ComputerUseLevel::AskEveryAction,
            ComputerUseLevel::TrustedAllowlist,
            ComputerUseLevel::TrustedChat,
        ];
        const POLICIES: [ElevatedPolicy; 3] = [
            ElevatedPolicy::Ask,
            ElevatedPolicy::AlwaysAllow,
            ElevatedPolicy::AlwaysRefuse,
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let cfg = ComputerUseConfig {
                level: rng.pick(&LEVELS),
                elevated_policy: rng.pick(&POLICIES),
                allowed_apps: rng.vec_of(3, |r| r.pick(&APPS).to_string()),
                denied_apps: rng.vec_of(2, |r| r.pick(&APPS).to_string()),
                ..ComputerUseConfig::default()
            };
            let process_name = if rng.coin() {
                rng.pick(&APPS).to_string()
            } else {
                rng.any_string(12)
            };
            let aimed_at_self = rng.coin();
            let (pid, modal_open) = if aimed_at_self {
                (Some(own()), rng.coin())
            } else {
                let other = own().wrapping_add(1 + rng.int_in(0, 1000) as u32);
                (rng.pick(&[None, Some(other)]), true)
            };
            let app = ForegroundApp {
                process_name,
                elevated: rng.coin(),
                pid,
            };
            let action_is_elevated = rng.coin();
            let trusted = rng.coin();
            let gate = decide_action_gate_with_policy(
                &cfg,
                Some(&app),
                action_is_elevated,
                trusted,
                own(),
                modal_open,
            );
            assert!(matches!(gate, ActionGate::Refuse(_)), "got {gate:?}");
        });
    }

    // N-04 regression: an unknown foreground app gets no input.
    /// **Validates: Requirements 4.1**
    #[test]
    fn pre_inject_check_refuses_unknown_foreground() {
        assert!(pre_inject_check(None, Some(7), &[], own(), false).is_err());
    }

    // N-04 regression: a foreground app whose owner PID is unknown gets no input.
    /// **Validates: Requirements 4.1**
    #[test]
    fn pre_inject_check_refuses_unknown_pid() {
        let app = app_with_pid(None);
        assert!(pre_inject_check(Some(&app), Some(7), &[], own(), false).is_err());
    }

    // M-01: the foreground changed to another process after the gate approved.
    /// **Validates: Requirements 1.1**
    #[test]
    fn pre_inject_check_refuses_a_different_pid_than_the_gated_app() {
        let app = app_with_pid(Some(own() + 1));
        let result = pre_inject_check(Some(&app), Some(own() + 2), &[], own(), false);
        assert!(result.is_err());
    }

    // M-01: an app on the denylist gets no input even when it was the gated app.
    /// **Validates: Requirements 1.2**
    #[test]
    fn pre_inject_check_refuses_a_denylisted_app() {
        let mut app = app_with_pid(Some(own() + 1));
        app.process_name = "KeePass.exe".to_string();
        let denied = vec!["keepass".to_string()];
        let result = pre_inject_check(Some(&app), Some(own() + 1), &denied, own(), false);
        assert!(result.is_err());
    }

    // Feature: beta6-reaudit-fixes, Property 2: Input is refused unless the foreground is a known foreign process
    /// **Validates: Requirements 4.1, 4.2, 4.3**
    #[test]
    fn property_pre_inject_check_needs_known_foreign_foreground() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const APPS: [&str; 4] = ["notepad.exe", "Code.exe", "bash", "muse.exe"];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let own_pid = rng.int_in(1, u64::from(u32::MAX)) as u32;
            let other_pid = own_pid.wrapping_add(1 + rng.int_in(0, 1000) as u32);
            let process_name = if rng.coin() {
                rng.pick(&APPS).to_string()
            } else {
                rng.any_string(12)
            };
            let elevated = rng.coin();
            let pid_choice = match rng.int_in(0, 3) {
                0 => None,
                1 => Some(None),
                2 => Some(Some(own_pid)),
                _ => Some(Some(other_pid)),
            };
            let fg = pid_choice.map(|pid| ForegroundApp {
                process_name,
                elevated,
                pid,
            });
            let modal_open = rng.coin();
            rng.note("fg", &fg);
            rng.note("own_pid", &own_pid);
            let known_foreign = fg
                .as_ref()
                .and_then(|app| app.pid)
                .is_some_and(|pid| pid != own_pid);
            let expected_ok = known_foreign && !modal_open;
            let gated = fg.as_ref().and_then(|app| app.pid);
            let result = pre_inject_check(fg.as_ref(), gated, &[], own_pid, modal_open);
            assert_eq!(result.is_ok(), expected_ok, "got {result:?}");
        });
    }

    // P-07: explicit behavioral scenarios for pre_inject_check without
    // restating the implementation logic.
    #[test]
    fn property_pre_inject_check_needs_the_gated_app() {
        let notepad = ForegroundApp {
            process_name: "notepad.exe".to_string(),
            elevated: false,
            pid: Some(200),
        };
        let unknown_pid = ForegroundApp {
            process_name: "notepad.exe".to_string(),
            elevated: false,
            pid: None,
        };
        let own = ForegroundApp {
            process_name: "muse-wrapper.exe".to_string(),
            elevated: false,
            pid: Some(100),
        };
        let denied = strings(&["notepad"]);

        assert!(pre_inject_check(Some(&notepad), Some(200), &[], 100, false).is_ok());
        assert_eq!(
            pre_inject_check(None, Some(200), &[], 100, false),
            Err("input refused: the foreground window is unknown")
        );
        assert_eq!(
            pre_inject_check(Some(&unknown_pid), Some(200), &[], 100, false),
            Err("input refused: the foreground window is unknown")
        );
        assert_eq!(
            pre_inject_check(Some(&own), Some(100), &[], 100, false),
            Err("input aimed at Rusty Muse itself is refused")
        );
        assert_eq!(
            pre_inject_check(Some(&notepad), Some(200), &[], 100, true),
            Err("input refused while a Rusty Muse approval or kill switch dialog is open")
        );
        assert_eq!(
            pre_inject_check(Some(&notepad), Some(999), &[], 100, false),
            Err("input refused: the foreground app changed after the approval")
        );
        assert_eq!(
            pre_inject_check(Some(&notepad), None, &[], 100, false),
            Err("input refused: the foreground app changed after the approval")
        );
        assert_eq!(
            pre_inject_check(Some(&notepad), Some(200), &denied, 100, false),
            Err("input refused: the foreground app is on the denylist")
        );
    }

    // P-06(a) regression: an app added to the denylist while the approval
    // dialog was open must block injection.
    #[test]
    fn denylist_added_during_approval_blocks_injection() {
        let fg = ForegroundApp {
            process_name: "notepad.exe".to_string(),
            elevated: false,
            pid: Some(200),
        };
        let snapshot_denied: Vec<String> = Vec::new();
        let result = post_approval_denied_check(
            Some(&fg),
            Some(200),
            &snapshot_denied,
            || vec!["notepad.exe".to_string()],
            100,
            false,
        );
        let err = result.expect_err("expected live denylist to refuse injection");
        assert!(err.contains("denylist"), "unexpected error: {err}");
    }

    fn cap_session(token: &str) -> TrustedChatSession {
        TrustedChatSession {
            id: "c1".to_string(),
            label: "Side chat".to_string(),
            token: token.to_string(),
            expiry: config::TrustedExpiry::Forever,
            created_at_epoch: 100,
            expires_at_epoch: None,
        }
    }

    /// Production path: authenticate the presented token, derive trust, run the gate.
    fn gate_for_token(
        cfg: &config::Config,
        token: &str,
        fg: &ForegroundApp,
        now: u64,
    ) -> ActionGate {
        let auth = crate::mcp_server::authenticate_token(Some(token), MAIN_TOKEN, cfg, now)
            .expect("valid capability token");
        let trusted = effective_trust(&cfg.computer_use, &auth, now);
        decide_action_gate_with_policy(&cfg.computer_use, Some(fg), false, trusted, own(), false)
    }

    // A-02 regression: a side-chat token must not skip approval in Ask every action.
    #[test]
    fn capability_token_prompts_when_level_is_ask_every_action() {
        let mut cfg = config::Config::default();
        cfg.computer_use.level = ComputerUseLevel::AskEveryAction;
        cfg.computer_use
            .trusted_chats
            .push(cap_session("cap-token"));
        let notepad = ForegroundApp {
            process_name: "notepad.exe".to_string(),
            elevated: false,
            pid: None,
        };
        assert_eq!(
            gate_for_token(&cfg, "cap-token", &notepad, 1000),
            ActionGate::Prompt
        );
    }

    // Feature: beta5-audit-fixes, Property 2: Capability tokens grant trust only in Trusted chat
    /// **Validates: Requirements 3.1, 3.3**
    #[test]
    fn capability_tokens_grant_trust_only_in_trusted_chat() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const APPS: [&str; 4] = ["notepad.exe", "Code.exe", "bash", "KeePass.exe"];
        const LEVELS: [ComputerUseLevel; 4] = [
            ComputerUseLevel::Off,
            ComputerUseLevel::ObserveOnly,
            ComputerUseLevel::AskEveryAction,
            ComputerUseLevel::TrustedAllowlist,
        ];
        const POLICIES: [ElevatedPolicy; 3] = [
            ElevatedPolicy::Ask,
            ElevatedPolicy::AlwaysAllow,
            ElevatedPolicy::AlwaysRefuse,
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let mut cfg = config::Config::default();
            cfg.computer_use.level = rng.pick(&LEVELS);
            cfg.computer_use.elevated_policy = rng.pick(&POLICIES);
            cfg.computer_use.allowed_apps = rng.vec_of(3, |r| r.pick(&APPS).to_string());
            cfg.computer_use.denied_apps = rng.vec_of(2, |r| r.pick(&APPS).to_string());
            cfg.computer_use
                .trusted_chats
                .push(cap_session("cap-token"));
            let process_name = if rng.coin() {
                rng.pick(&APPS).to_string()
            } else {
                rng.ascii_string(12)
            };
            let app = ForegroundApp {
                process_name,
                elevated: false,
                pid: None,
            };
            let gate = gate_for_token(&cfg, "cap-token", &app, 1000);
            let allowlisted = cfg.computer_use.level == ComputerUseLevel::TrustedAllowlist
                && app_matches_list(&app.process_name, &cfg.computer_use.allowed_apps);
            if !allowlisted {
                assert_ne!(gate, ActionGate::Proceed);
            }
        });
    }

    static KILL_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Serializes tests that use the global tracker and starts each from an empty list.
    fn kill_test_guard() -> std::sync::MutexGuard<'static, ()> {
        let guard = KILL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        drain_spawned();
        guard
    }

    fn drain_spawned() {
        if let Ok(mut list) = SPAWNED.lock() {
            list.clear();
        }
    }

    /// Empties the tracker when dropped, so an entry naming the test process
    /// itself never outlives the test, even when an assertion fails.
    struct DrainOnDrop;

    impl Drop for DrainOnDrop {
        fn drop(&mut self) {
            drain_spawned();
        }
    }

    fn spawned_contains(pid: u32) -> bool {
        SPAWNED
            .lock()
            .is_ok_and(|list| list.iter().any(|entry| entry.pid == pid))
    }

    // M-11: a non-elevated entry that did not stop is counted as stuck, not as
    // an elevated survivor. The entry names this test process with its real
    // start time, so prune keeps it; the injected stopper reports it survived.
    /// **Validates: Requirements 11.1**
    #[test]
    fn non_elevated_entry_that_does_not_stop_is_counted_as_stuck() {
        let _guard = kill_test_guard();
        let _drain = DrainOnDrop;
        let pid = std::process::id();
        let started = process_start_time(pid);
        assert!(started.is_some(), "no start time for the test process");
        if let Ok(mut list) = SPAWNED.lock() {
            list.push(Tracked {
                child: None,
                pid,
                elevated: false,
                started,
            });
        }
        let report = kill_ai_processes_with(|_| (false, Vec::new()));
        assert_eq!(report.stuck, 1, "stuck");
        assert_eq!(report.elevated_survivors, 0, "elevated survivors");
        assert_eq!(report.killed, 0, "killed");
        assert_eq!(report.stuck_pids, vec![pid], "stuck PIDs");
    }

    // P-06(b) regression: surviving descendant PIDs must be counted and named.
    #[test]
    fn surviving_descendant_pids_are_counted_and_named_in_report() {
        let mut report = KillReport::default();
        let mut survivors = Vec::new();
        record_tree_survivors(
            &mut report,
            &mut survivors,
            &[(7001, 10), (7002, 20)],
            false,
        );
        assert_eq!(report.stuck, 2);
        assert_eq!(report.stuck_pids, vec![7001, 7002]);
        assert_eq!(survivors.len(), 2);
    }

    // Q-01 regression: a surviving descendant of an exited root stays tracked
    // with its start time so subsequent kill switch presses retry it.
    #[test]
    fn surviving_descendant_stays_tracked_and_is_retried_on_next_kill_press() {
        let _guard = kill_test_guard();
        let _drain = DrainOnDrop;
        let pid = std::process::id();
        let started = process_start_time(pid).expect("start time for test process");
        if let Ok(mut list) = SPAWNED.lock() {
            list.push(Tracked {
                child: None,
                pid,
                elevated: true,
                started: None,
            });
        }
        let first = kill_ai_processes_with(|_| (true, vec![(pid, started)]));
        assert_eq!(first.killed, 1, "root stopped");
        assert_eq!(first.elevated_survivors, 1, "elevated descendant survived");
        assert_eq!(first.elevated_pids, vec![pid]);
        assert_eq!(first.stuck, 0);
        assert!(
            spawned_contains(pid),
            "surviving descendant must stay tracked for retry"
        );

        let second = kill_ai_processes_with(|entry| {
            assert_eq!(entry.pid, pid);
            assert_eq!(entry.started, Some(started));
            (false, Vec::new())
        });
        assert_eq!(second.elevated_survivors, 1);
        assert_eq!(second.elevated_pids, vec![pid]);
        assert_eq!(second.stuck, 0);
        assert!(spawned_contains(pid));

        let third = kill_ai_processes_with(|entry| {
            assert_eq!(entry.pid, pid);
            (true, Vec::new())
        });
        assert_eq!(third.killed, 1);
        assert_eq!(third.elevated_survivors, 0);
        assert_eq!(third.stuck, 0);
        assert!(!spawned_contains(pid));
    }

    // M-11: an elevated entry with no start time can never be signalled. It is
    // reported once and dropped, so later presses do not repeat it forever.
    /// **Validates: Requirements 11.2**
    #[test]
    fn elevated_entry_without_start_time_is_reported_once_and_dropped() {
        let _guard = kill_test_guard();
        let _drain = DrainOnDrop;
        let pid = std::process::id();
        if let Ok(mut list) = SPAWNED.lock() {
            list.push(Tracked {
                child: None,
                pid,
                elevated: true,
                started: None,
            });
        }
        let first = kill_ai_processes_with(|_| (false, Vec::new()));
        assert_eq!(first.elevated_survivors, 1, "first press");
        assert!(!spawned_contains(pid), "entry still tracked after report");
        let second = kill_ai_processes_with(|_| (false, Vec::new()));
        assert_eq!(second.elevated_survivors, 0, "second press");
    }

    // P-07: independent oracle and structural invariants for select_descendants
    // (sorted ascending, unique, excludes root, never follows cycles or equal/earlier
    // creation times).
    #[test]
    fn property_select_descendants_respects_creation_order() {
        let cycle_and_mixed = [
            (2, 3, 20),
            (3, 2, 25),
            (10, 1, 50),
            (11, 1, 51),
            (12, 11, 51),
            (13, 11, 55),
            (14, 13, 90),
            (15, 10, 99),
            (16, 999, 100),
            (17, 1, 49),
            (18, 17, 120),
        ];
        let got = select_descendants(&cycle_and_mixed, 1, 50);
        assert_eq!(got, vec![11, 13, 14]);
        assert!(
            got.windows(2).all(|w| w[0] < w[1]),
            "must be strictly sorted"
        );

        let by_pid = |pid: u32| -> Option<(u32, u64)> {
            cycle_and_mixed
                .iter()
                .find(|&&(p, _, _)| p == pid)
                .map(|&(_, parent, t)| (parent, t))
        };
        let is_valid_descendant = |pid: u32| -> bool {
            let mut cur = pid;
            let mut seen = vec![cur];
            loop {
                let Some((parent, cur_time)) = by_pid(cur) else {
                    return false;
                };
                if parent == 1 {
                    return cur_time > 50;
                }
                let Some((_, parent_time)) = by_pid(parent) else {
                    return false;
                };
                if cur_time <= parent_time || seen.contains(&parent) {
                    return false;
                }
                seen.push(parent);
                cur = parent;
            }
        };
        for &(pid, _, _) in &cycle_and_mixed {
            assert_eq!(got.contains(&pid), is_valid_descendant(pid), "pid={pid}");
        }
    }

    // M-07 example: a process whose recorded parent is the root but which was
    // created before the root started belongs to a reused PID. It is excluded
    // together with its own children; an equal creation time is excluded too.
    /// **Validates: Requirements 7.1**
    #[test]
    fn select_descendants_skips_a_reused_parent_pid() {
        let procs = [
            (10, 1, 5),
            (11, 10, 99),
            (12, 1, 60),
            (13, 12, 60),
            (14, 12, 61),
            (15, 14, 70),
        ];
        assert_eq!(select_descendants(&procs, 1, 50), vec![12, 14, 15]);
    }

    // N-07 regression: an elevated entry the kill switch could not stop stays
    // tracked and is reported again by the next press. The entry names this
    // test process with its real start time, so prune keeps it; the injected
    // stopper reports it survived and never signals anything.
    /// **Validates: Requirements 6.1**
    #[test]
    fn elevated_survivor_stays_tracked_and_is_reported_again() {
        let _guard = kill_test_guard();
        let _drain = DrainOnDrop;
        let pid = std::process::id();
        let started = process_start_time(pid);
        assert!(started.is_some(), "no start time for the test process");
        if let Ok(mut list) = SPAWNED.lock() {
            list.push(Tracked {
                child: None,
                pid,
                elevated: true,
                started,
            });
        }
        let mut asked = 0;
        let first = kill_ai_processes_with(|entry| {
            assert_eq!(entry.pid, pid);
            asked += 1;
            (false, Vec::new())
        });
        assert_eq!(first.elevated_survivors, 1, "first press");
        assert_eq!(first.elevated_pids, vec![pid], "first press PIDs");
        assert!(spawned_contains(pid), "survivor dropped after first press");
        let second = kill_ai_processes_with(|entry| {
            assert_eq!(entry.pid, pid);
            asked += 1;
            (false, Vec::new())
        });
        assert_eq!(second.elevated_survivors, 1, "second press");
        assert_eq!(second.elevated_pids, vec![pid], "second press PIDs");
        assert!(spawned_contains(pid), "survivor dropped after second press");
        assert_eq!(asked, 2, "the stopper must be asked on every press");
    }

    // N-08 regression: a descendant is signalled only while its parent PID and
    // start time still match what the scan found.
    /// **Validates: Requirements 6.3**
    #[cfg(target_os = "linux")]
    #[test]
    fn descendant_is_verified_by_parent_and_start_time() {
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn untracked sleep");
        let pid = child.id();
        let ppid = std::process::id();
        let start = process_start_time(pid);
        let real = start.map(|start| descendant_still_matches(pid, ppid, start));
        let late = start.map(|start| descendant_still_matches(pid, ppid, start + 1));
        let wrong_parent = start.map(|start| descendant_still_matches(pid, ppid + 1, start));
        let _ = child.kill();
        let _ = child.wait();
        assert!(start.is_some(), "no start time for sleep {pid}");
        assert_eq!(real, Some(true), "real parent and start time");
        assert_eq!(late, Some(false), "a different start time must not match");
        assert_eq!(
            wrong_parent,
            Some(false),
            "a different parent must not match"
        );
    }

    /// True when the PID no longer names a live process (absent, zombie or dead).
    #[cfg(target_os = "linux")]
    fn is_gone(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit_once(')')
                .and_then(|(_, after)| after.split_whitespace().next())
                .is_some_and(|state| state == "Z" || state == "X"),
            Err(_) => true,
        }
    }

    #[cfg(target_os = "linux")]
    fn wait_until_gone(pid: u32, limit: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if is_gone(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        is_gone(pid)
    }

    // A-05 regression: a tracked PID that Rusty Muse holds no handle for (for
    // example a PID the OS reused for a user process) is never signalled.
    /// **Validates: Requirements 7.1, 7.2**
    #[cfg(target_os = "linux")]
    #[test]
    fn kill_switch_never_signals_a_pid_it_does_not_own() {
        let _guard = kill_test_guard();
        let mut user = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn untracked sleep");
        track_pid_for_test(user.id());
        kill_ai_processes();
        let still_running = matches!(user.try_wait(), Ok(None));
        let _ = user.kill();
        let _ = user.wait();
        assert!(still_running, "kill switch signalled a PID it does not own");
    }

    // A process the AI started through Rusty Muse is stopped by the kill switch.
    /// **Validates: Requirements 7.1**
    #[cfg(target_os = "linux")]
    #[test]
    fn kill_switch_stops_a_tracked_process() {
        let _guard = kill_test_guard();
        let started = spawn_tracked_command("sleep", &["30".to_string()], false, None);
        let pid = match started {
            Ok(Some(pid)) => pid,
            other => panic!("spawn tracked sleep: {other:?}"),
        };
        assert_eq!(kill_ai_processes().killed, 1);
        assert!(
            wait_until_gone(pid, Duration::from_secs(2)),
            "tracked sleep {pid} survived the kill switch"
        );
    }

    // A-05 regression: a tracked process that already exited is pruned, not
    // signalled and not counted as killed.
    /// **Validates: Requirements 7.4**
    #[cfg(target_os = "linux")]
    #[test]
    fn kill_switch_prunes_exited_processes() {
        let _guard = kill_test_guard();
        let started = spawn_tracked_command("true", &[], false, None);
        assert!(started.is_ok(), "spawn tracked true: {started:?}");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(kill_ai_processes().killed, 0);
    }

    // P-07: exercise the real Windows ToolHelp snapshot and handle termination
    // path against a cmd.exe -> ping.exe tree while verifying an unrelated ping
    // survives untouched.
    #[cfg(windows)]
    #[test]
    fn kill_switch_stops_windows_descendant_tree_and_leaves_unrelated_process() {
        let _guard = kill_test_guard();
        let _drain = DrainOnDrop;
        let mut unrelated = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn unrelated ping");
        let args = vec!["/c".to_string(), "ping -n 30 127.0.0.1".to_string()];
        let root_pid = spawn_tracked_command("cmd.exe", &args, false, None)
            .expect("spawn tracked cmd")
            .expect("cmd pid");
        let root_start = process_start_time(root_pid).expect("cmd start time");
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut descendants: Vec<(u32, u64)> = Vec::new();
        while Instant::now() < deadline {
            let procs = snapshot_processes();
            let found = select_descendants(&procs, root_pid, root_start);
            if !found.is_empty() {
                descendants = found
                    .into_iter()
                    .filter_map(|pid| Some((pid, procs.iter().find(|p| p.0 == pid)?.2)))
                    .collect();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !descendants.is_empty(),
            "expected cmd.exe to spawn a ping.exe descendant"
        );
        let report = kill_ai_processes();
        let end_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end_deadline {
            if descendants
                .iter()
                .all(|&(pid, start)| process_start_time(pid) != Some(start))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let surviving_descendants: Vec<u32> = descendants
            .iter()
            .filter(|&&(pid, start)| process_start_time(pid) == Some(start))
            .map(|&(pid, _)| pid)
            .collect();
        let unrelated_alive = matches!(unrelated.try_wait(), Ok(None));
        let _ = unrelated.kill();
        let _ = unrelated.wait();
        assert_eq!(report.killed, 1, "report={report:?}");
        assert_eq!(report.stuck, 0, "report={report:?}");
        assert_eq!(report.elevated_survivors, 0, "report={report:?}");
        assert!(
            surviving_descendants.is_empty(),
            "descendants survived: {surviving_descendants:?}"
        );
        assert!(unrelated_alive, "unrelated ping process was stopped");
    }

    // P-07: exercise the real Linux /proc descendant scan and signalling path
    // against an sh -> sleep tree while verifying an unrelated sleep survives.
    #[cfg(target_os = "linux")]
    #[test]
    fn kill_switch_stops_linux_descendant_tree_and_leaves_unrelated_process() {
        let _guard = kill_test_guard();
        let _drain = DrainOnDrop;
        let mut unrelated = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn unrelated sleep");
        let args = vec!["-c".to_string(), "sleep 30 & wait".to_string()];
        let root_pid = spawn_tracked_command("sh", &args, false, None)
            .expect("spawn tracked sh")
            .expect("sh pid");
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut descendants: Vec<u32> = Vec::new();
        while Instant::now() < deadline {
            let mut found = Vec::new();
            collect_descendants(root_pid, &mut found);
            if !found.is_empty() {
                descendants = found.into_iter().map(|(pid, _, _)| pid).collect();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !descendants.is_empty(),
            "expected sh to spawn a sleep descendant"
        );
        let report = kill_ai_processes();
        let surviving_descendants: Vec<u32> = descendants
            .into_iter()
            .filter(|&pid| !wait_until_gone(pid, Duration::from_secs(2)))
            .collect();
        let unrelated_alive = matches!(unrelated.try_wait(), Ok(None));
        let _ = unrelated.kill();
        let _ = unrelated.wait();
        assert_eq!(report.killed, 1, "report={report:?}");
        assert_eq!(report.stuck, 0, "report={report:?}");
        assert_eq!(report.elevated_survivors, 0, "report={report:?}");
        assert!(
            surviving_descendants.is_empty(),
            "descendants survived: {surviving_descendants:?}"
        );
        assert!(unrelated_alive, "unrelated sleep process was stopped");
    }

    // A-06 regression: an approval granted before a kill switch press must not run.
    /// **Validates: Requirements 7.5**
    #[test]
    fn approval_from_before_kill_switch_is_stale() {
        let captured = kill_epoch();
        bump_kill_epoch();
        assert!(!approval_still_valid(captured, kill_epoch()));
    }

    // Feature: beta5-audit-fixes, Property 9: An approval from an older kill epoch never runs
    /// **Validates: Requirements 7.5**
    #[test]
    fn approval_runs_only_in_its_own_kill_epoch() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let captured = rng.next_u64();
            let mut current = rng.next_u64();
            if rng.coin() {
                current = captured;
            }
            rng.note("captured", &captured);
            rng.note("current", &current);
            assert_eq!(approval_still_valid(captured, current), captured == current);
        });
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// **Validates: Requirements 8.3**
    #[test]
    fn elevating_commands_are_treated_as_elevated() {
        for command in [
            "pkexec",
            "sudo",
            "C:\\Windows\\System32\\runas.exe",
            "/usr/bin/doas",
            "gsudo.exe",
        ] {
            assert!(implies_elevation(command, &[]), "{command}");
        }
        let split = strings(&["-Command", "Start-Process", "x", "-Verb", "RunAs"]);
        assert!(implies_elevation("powershell", &split));
        let joined = strings(&["-Command", "Start-Process x -verb runas"]);
        assert!(implies_elevation("powershell", &joined));
        assert!(!implies_elevation("notepad.exe", &[]));
        assert!(!implies_elevation("ls", &strings(&["-la"])));
    }

    /// **Validates: Requirements 3.1**
    #[test]
    fn elevated_batch_examples() {
        let meta = strings(&["a&calc"]);
        assert!(elevated_batch_refusal("C:\\x\\run.bat", &meta).is_some());
        assert!(elevated_batch_refusal("run.cmd", &strings(&["plain"])).is_none());
        assert!(elevated_batch_refusal("tool.exe", &strings(&["a&b"])).is_none());
    }

    // P-03 and P-04(a) regression: extensionless commands can resolve to .bat/.cmd
    // via PATHEXT, and quotes/parentheses can break cmd argument boundaries.
    #[test]
    fn elevated_extensionless_and_quote_paren_batch_args_are_refused() {
        // P-03: extensionless targets with cmd metacharacters
        assert!(elevated_batch_refusal("run", &strings(&["a&calc"])).is_some());
        assert!(elevated_batch_refusal("C:\\Tools\\run", &strings(&["a|calc"])).is_some());
        assert!(elevated_batch_refusal("C:\\my.dir\\run", &strings(&["a&calc"])).is_some());
        assert!(elevated_batch_refusal("run.", &strings(&["a&calc"])).is_some());
        assert!(elevated_batch_refusal("run", &strings(&["--plain", "value"])).is_none());
        assert!(
            elevated_batch_refusal("C:\\Tools\\tool.exe", &strings(&["a&b", "a\"b", "(x)"]))
                .is_none()
        );

        // P-04(a): quote and parenthesis metacharacters
        assert!(elevated_batch_refusal("run.bat", &strings(&["hello\"world"])).is_some());
        assert!(elevated_batch_refusal("run.cmd", &strings(&["(echo)"])).is_some());
        assert!(elevated_batch_refusal("run.bat", &strings(&["a)b"])).is_some());
        assert!(elevated_batch_refusal("run", &strings(&["hello\"world"])).is_some());
        assert!(elevated_batch_refusal("run.bat", &strings(&["plain", "--flag=1"])).is_none());
    }

    // Q-03 regression: non-Windows targets are not subject to cmd.exe PATHEXT
    // rules, and Windows extensionless targets resolve via cwd + PATH + PATHEXT.
    #[test]
    fn elevated_batch_refusal_respects_os_and_windows_pathext() {
        let base = std::env::temp_dir().join(format!("muse-q03-pathext-{}", std::process::id()));
        let exe_dir = base.join("exe_dir");
        let bat_dir = base.join("bat_dir");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&exe_dir).expect("create exe_dir");
        std::fs::create_dir_all(&bat_dir).expect("create bat_dir");
        std::fs::write(exe_dir.join("mytool.exe"), b"exe").expect("seed exe");
        std::fs::write(bat_dir.join("mytool.bat"), b"bat").expect("seed bat");
        let pathext = strings(&[".com", ".exe", ".bat", ".cmd"]);

        let linux_res = elevated_batch_refusal_with_env(
            "sh",
            &strings(&["-c", "echo \"hi\" && (id)"]),
            false,
            None,
            &[],
            &[],
        );
        let win_exe_res = elevated_batch_refusal_with_env(
            "mytool",
            &strings(&["a&b", "(x)"]),
            true,
            Some(&exe_dir),
            &[],
            &pathext,
        );
        let win_shadow_res = elevated_batch_refusal_with_env(
            "mytool",
            &strings(&["a&b"]),
            true,
            Some(&bat_dir),
            std::slice::from_ref(&exe_dir),
            &pathext,
        );
        let win_unresolved_res = elevated_batch_refusal_with_env(
            "nosuchtool",
            &strings(&["a&b"]),
            true,
            Some(&exe_dir),
            &[],
            &pathext,
        );
        let _ = std::fs::remove_dir_all(&base);

        assert!(linux_res.is_none(), "linux={linux_res:?}");
        assert!(win_exe_res.is_none(), "win_exe={win_exe_res:?}");
        assert!(win_shadow_res.is_some(), "win_shadow={win_shadow_res:?}");
        assert!(
            win_unresolved_res.is_some(),
            "win_unresolved={win_unresolved_res:?}"
        );
    }

    // P-03, P-04(a), P-07: explicit behavioral matrix for elevated batch and
    // extensionless targets across all 10 cmd-sensitive characters without
    // restating the implementation logic.
    #[test]
    fn elevated_batch_files_with_metacharacters_are_refused() {
        const META_ARGS: [&str; 10] = [
            "a&b", "a|b", "a<b", "a>b", "a^b", "%VAR%", "!VAR!", "a\"b", "(a)", "a)b",
        ];
        const DANGEROUS_TARGETS: [&str; 10] = [
            "run.bat",
            "C:\\x\\RUN.BAT",
            "run.bat ",
            "run.bat.",
            "run.cmd",
            "C:\\x\\Setup.Cmd .",
            "run",
            "C:\\my.dir\\run",
            "/usr/bin/run",
            "run.",
        ];
        const SAFE_TARGETS: [&str; 4] = [
            "tool.exe",
            "script.ps1",
            "wrapper.cmd.exe",
            "C:\\Tools\\app.com",
        ];
        const SAFE_ARGS: [&str; 4] = ["plain", "--flag=1", "two words", "path/to/file.txt"];

        for target in DANGEROUS_TARGETS {
            for arg in META_ARGS {
                assert!(
                    elevated_batch_refusal(target, &strings(&[arg])).is_some(),
                    "expected refusal for target={target:?} arg={arg:?}"
                );
            }
            assert!(
                elevated_batch_refusal(target, &strings(&SAFE_ARGS)).is_none(),
                "expected allow for safe args on target={target:?}"
            );
        }
        for target in SAFE_TARGETS {
            for arg in META_ARGS {
                assert!(
                    elevated_batch_refusal(target, &strings(&[arg])).is_none(),
                    "expected allow for non-batch target={target:?} arg={arg:?}"
                );
            }
        }
    }

    /// **Validates: Requirements 8.4**
    #[test]
    fn denied_apps_apply_to_the_command_basename() {
        let denied = strings(&["keepass"]);
        assert!(command_is_denied("C:\\Tools\\KeePass.exe", &denied));
        assert!(!command_is_denied("/usr/bin/vim", &denied));
    }

    /// **Validates: Requirements 8.1, 8.2**
    #[test]
    fn approval_shows_arguments_and_audit_hides_them() {
        let args = strings(&["--alpha", "two words"]);
        let summary = approval_summary("tool", &args, Some("C:\\work"), false);
        assert!(summary.contains("--alpha"), "{summary}");
        assert!(summary.contains("two words"), "{summary}");
        assert!(summary.contains("C:\\work"), "{summary}");
        let secret = strings(&["secret-arg-123"]);
        let audit = audit_summary("tool", &secret, false);
        assert!(!audit.contains("secret-arg-123"), "{audit}");
    }

    /// Number of arguments the summary says it left out, 0 when it says nothing.
    fn omitted_count(summary: &str) -> usize {
        let Some(end) = summary.rfind(" more argument(s)") else {
            return 0;
        };
        let head = &summary[..end];
        let number = head.trim_end_matches(|c: char| c.is_ascii_digit());
        head[number.len()..].parse().unwrap_or(0)
    }

    // Feature: beta5-audit-fixes, Property 10: The approval summary shows every argument within bounds
    /// **Validates: Requirements 8.1, 8.2**
    #[test]
    fn approval_summary_shows_every_argument_within_bounds() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const FIXED: &str = "0123456789 arg(s) elevated=true false pid";
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let command = rng.ascii_string(40);
            let args = rng.vec_of(12, |r| r.any_string(300));
            let cwd = if rng.coin() {
                Some(rng.ascii_string(60))
            } else {
                None
            };
            let elevated = rng.coin();
            let summary = approval_summary(&command, &args, cwd.as_deref(), elevated);
            match &cwd {
                Some(dir) => assert!(summary.contains(dir.as_str()), "{summary}"),
                None => assert!(summary.contains("(inherited)"), "{summary}"),
            }
            assert!(summary.chars().count() <= 2000 + 80, "too long");
            let omitted = omitted_count(&summary);
            assert!(omitted <= args.len(), "{summary}");
            for arg in &args[..args.len() - omitted] {
                let head: String = arg.chars().take(200).collect();
                assert!(summary.contains(&head), "missing {head:?}");
            }

            let audit = audit_summary(&command, &args, elevated);
            for arg in &args {
                let fixed_only = arg.chars().all(|c| FIXED.contains(c));
                if arg.chars().count() <= 3 || command.contains(arg.as_str()) || fixed_only {
                    continue;
                }
                assert!(!audit.contains(arg.as_str()), "{audit}");
            }
        });
    }

    // Feature: beta5-audit-fixes, Property 11: PowerShell quoting keeps each argument one literal
    /// **Validates: Requirements 8.5**
    #[test]
    fn powershell_quoting_keeps_each_argument_one_literal() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let parts = rng.vec_of(40, |r| {
                if r.coin() {
                    r.pick(&QUOTES).to_string()
                } else {
                    r.any_string(2)
                }
            });
            let input: String = parts.concat();
            rng.note("input", &input);
            let quoted = ps_single_quote(&input);
            let chars: Vec<char> = quoted.chars().collect();
            assert!(chars.len() >= 2, "{quoted:?}");
            assert_eq!(chars[0], '\'', "{quoted:?}");
            assert_eq!(chars[chars.len() - 1], '\'', "{quoted:?}");
            let mut run = 0usize;
            for &c in &chars[1..chars.len() - 1] {
                if QUOTES.contains(&c) {
                    run += 1;
                } else {
                    assert!(run.is_multiple_of(2), "odd quote run in {quoted:?}");
                    run = 0;
                }
            }
            assert!(run.is_multiple_of(2), "odd quote run in {quoted:?}");
        });
    }

    #[test]
    fn png_encoder_and_base64_match_known_vectors() {
        let png = encode_rgba_png(1, 1, &[255, 0, 0, 255]).expect("encode 1x1 png");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 1);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 1);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    // Screenshot cap: a 3x2 image halved keeps the top-left pixel of each 2x2 block.
    #[test]
    fn downscale_rgba_keeps_one_pixel_per_block() {
        let pixels: Vec<u8> = (0..6u8).flat_map(|i| [i, i, i, 255]).collect();
        let (w, h, small) = downscale_rgba(3, 2, &pixels, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(small, vec![0, 0, 0, 255, 2, 2, 2, 255]);
        assert_eq!(screenshot_scale(3, 2, 1024), 1);
    }

    /// Uncompressed RGBA bytes plus one filter byte per row.
    fn screenshot_payload(width: u32, height: u32) -> usize {
        width as usize * height as usize * 4 + height as usize
    }

    // Feature: beta5-audit-fixes, Property 14: Screenshot payload stays under the cap
    // **Validates: Requirements 11.3**
    #[test]
    fn property_screenshot_payload_stays_under_the_cap() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let width = rng.int_in(1, 16_384) as u32;
            let height = rng.int_in(1, 16_384) as u32;
            let factor = screenshot_scale(width, height, SCREENSHOT_MAX_BYTES);
            assert!(factor >= 1, "factor {factor} for {width}x{height}");
            let scaled_w = width.div_ceil(factor);
            let scaled_h = height.div_ceil(factor);
            assert!(
                screenshot_payload(scaled_w, scaled_h) <= SCREENSHOT_MAX_BYTES,
                "{width}x{height} scaled 1/{factor} is {scaled_w}x{scaled_h}"
            );
            if png_size_bound(width, height) <= SCREENSHOT_MAX_BYTES {
                assert_eq!(factor, 1, "{width}x{height} already fits");
            }
        });
    }

    /// Encodes the image `screenshot_scale` picks for `width` x `height` under
    /// `cap` and returns the scaled size, the factor and the PNG length.
    fn encoded_screenshot_len(width: u32, height: u32, cap: usize) -> (u32, u32, u32, usize) {
        let factor = screenshot_scale(width, height, cap);
        let w = width.div_ceil(factor);
        let h = height.div_ceil(factor);
        let pixels = vec![0u8; w as usize * h as usize * 4];
        let png = encode_rgba_png(w, h, &pixels).expect("encode screenshot");
        (w, h, factor, png.len())
    }

    // N-16: the tallest one-pixel-wide image whose raw estimate fits 70000 bytes
    // spans two stored blocks, and the PNG overhead pushes it over the cap.
    /// **Validates: Requirements 10.3**
    #[test]
    fn a_screenshot_at_the_raw_estimate_boundary_still_fits_the_cap() {
        let cap = 70_000;
        let height = (cap / 5) as u32;
        assert_eq!(screenshot_payload(1, height), cap);
        let (w, h, factor, len) = encoded_screenshot_len(1, height, cap);
        assert!(
            len <= cap,
            "1x{height} scaled 1/{factor} to {w}x{h} encodes to {len} > {cap}"
        );
    }

    // Feature: beta6-reaudit-fixes, Property 6: The encoded screenshot fits the cap
    /// **Validates: Requirements 10.3**
    #[test]
    fn property_the_encoded_screenshot_fits_the_cap() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let width = rng.int_in(1, 4096) as u32;
            let height = rng.int_in(1, 4096) as u32;
            let mut cap = rng.int_in(1024, 64 * 1024) as usize;
            if rng.coin() {
                // Put the cap just above the raw estimate of the size the
                // first cap picks, where the PNG overhead decides the result.
                let factor = screenshot_scale(width, height, cap);
                let w = width.div_ceil(factor);
                let h = height.div_ceil(factor);
                cap = screenshot_payload(w, h) + rng.int_in(0, 63) as usize;
                rng.note("boundary cap", &cap);
            }
            let factor = screenshot_scale(width, height, cap);
            let w = width.div_ceil(factor);
            let h = height.div_ceil(factor);
            if factor == width.max(height) && png_size_bound(w, h) > cap {
                // Even a 1x1 image does not fit this cap.
                return;
            }
            let (w, h, factor, len) = encoded_screenshot_len(width, height, cap);
            assert!(
                len <= cap,
                "{width}x{height} scaled 1/{factor} to {w}x{h} encodes to {len} > {cap}"
            );
        });
    }

    // N-05: spellings the beta.5 word match missed.
    #[test]
    fn implies_elevation_catches_quoted_and_punctuated_runas() {
        for command in [
            "Start-Process x -Verb 'RunAs'",
            "Start-Process x -Verb \"RunAs\"",
            "Start-Process x -Verb RunAs; echo done",
            "Start-Process x -Verb:'RunAs'",
            "Start-Process x -Verb:RunAs",
        ] {
            let args = ["-Command".to_string(), command.to_string()];
            assert!(implies_elevation("powershell", &args), "{command}");
        }
        let open = ["-Verb".to_string(), "Open".to_string()];
        assert!(!implies_elevation("powershell", &open));
    }

    // Feature: beta6-reaudit-fixes, Property 3: Elevation spellings are detected
    /// **Validates: Requirements 5.1**
    #[test]
    fn property_elevation_spellings_are_detected() {
        use crate::test_support::{for_each_case, Rng, ITERATIONS, SEEDS};

        fn random_case(rng: &mut Rng, word: &str) -> String {
            let mut out = String::new();
            for c in word.chars() {
                let upper = rng.coin();
                out.push(if upper { c.to_ascii_uppercase() } else { c });
            }
            out
        }

        const QUOTES: [&str; 3] = ["", "'", "\""];
        const SEPARATORS: [&str; 3] = [" ", "   ", ":"];
        const TRAILS: [&str; 4] = ["", ";", ")", ","];
        const PREFIXES: [&str; 3] = [
            "Start-Process x",
            "Start-Process -FilePath cmd.exe",
            "& { Start-Process notepad",
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let verb = random_case(rng, "-verb");
            let quote = rng.pick(&QUOTES);
            let runas = format!("{quote}{}{quote}", random_case(rng, "runas"));
            let separator = rng.pick(&SEPARATORS);
            let trail = rng.pick(&TRAILS);
            let mut args: Vec<String> = Vec::new();
            if rng.coin() {
                let prefix = rng.pick(&PREFIXES);
                args.push("-Command".to_string());
                args.push(format!("{prefix} {verb}{separator}{runas}{trail}"));
            } else if separator == ":" {
                args.push("x".to_string());
                args.push(format!("{verb}:{runas}{trail}"));
            } else {
                args.push("x".to_string());
                args.push(verb);
                args.push(format!("{runas}{trail}"));
            }
            assert!(implies_elevation("powershell", &args), "{args:?}");
        });
    }

    /// Splits `s` with the `CommandLineToArgvW` argument rules (not the
    /// program-name rules), as the post-2008 msvcrt parser does:
    /// - space and tab separate arguments outside quotes;
    /// - `"` toggles quoting, and inside quotes `""` is one literal `"`;
    /// - 2n backslashes then `"` give n backslashes, and the `"` is a quote mark;
    /// - 2n+1 backslashes then `"` give n backslashes and a literal `"`;
    /// - backslashes not followed by `"` are literal;
    /// - a lone `""` is an empty argument.
    fn parse_windows_cmdline(s: &str) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        let mut args = Vec::new();
        let mut i = 0;
        loop {
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            if i >= chars.len() {
                return args;
            }
            let mut arg = String::new();
            let mut in_quotes = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    let start = i;
                    while i < chars.len() && chars[i] == '\\' {
                        i += 1;
                    }
                    let n = i - start;
                    if chars.get(i) == Some(&'"') {
                        arg.extend(std::iter::repeat_n('\\', n / 2));
                        if !n.is_multiple_of(2) {
                            arg.push('"');
                            i += 1;
                        }
                    } else {
                        arg.extend(std::iter::repeat_n('\\', n));
                    }
                } else if c == '"' {
                    if in_quotes && chars.get(i + 1) == Some(&'"') {
                        arg.push('"');
                        i += 2;
                    } else {
                        in_quotes = !in_quotes;
                        i += 1;
                    }
                } else if !in_quotes && matches!(c, ' ' | '\t') {
                    break;
                } else {
                    arg.push(c);
                    i += 1;
                }
            }
            args.push(arg);
        }
    }

    // The test parser matches the documented CommandLineToArgvW examples.
    #[test]
    fn parse_windows_cmdline_matches_documented_examples() {
        let cases: [(&str, &[&str]); 6] = [
            (r#""abc" d e"#, &["abc", "d", "e"]),
            (r#"a\\b d"e f"g h"#, &[r"a\\b", "de fg", "h"]),
            (r#"a\\\"b c d"#, &[r#"a\"b"#, "c", "d"]),
            (r#"a\\\\"b c" d e"#, &[r"a\\b c", "d", "e"]),
            (r#"a"b"" c d"#, &[r#"ab" c d"#]),
            (r#""" x"#, &["", "x"]),
        ];
        for (line, expected) in cases {
            assert_eq!(parse_windows_cmdline(line), expected, "{line}");
        }
    }

    // Feature: beta6-reaudit-fixes, Property 4: Windows command line quoting round trips
    /// **Validates: Requirements 5.2, 5.3**
    #[test]
    fn property_windows_cmdline_quoting_round_trips() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const PIECES: [&str; 8] = [" ", "\t", "\"", "\\", "\\\\", "\\\"", "\"\"", ""];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let args: Vec<String> = rng.vec_of(8, |r| {
                let pieces = r.vec_of(6, |r| {
                    if r.coin() {
                        r.pick(&PIECES).to_string()
                    } else {
                        r.any_string(4)
                    }
                });
                pieces.concat().replace('\0', "")
            });
            let line = windows_cmdline_quote(&args);
            rng.note("line", &line);
            assert_eq!(parse_windows_cmdline(&line), args, "{line:?}");
        });
    }

    #[test]
    fn trailing_dot_dot_in_stem_and_relative_cwd_cannot_bypass_command_guards() {
        assert!(command_is_denied(
            "powershell.exe.",
            &strings(&["powershell"])
        ));
        assert!(command_is_denied(
            r"C:\Windows\System32\cmd.exe.",
            &strings(&["cmd.exe"])
        ));
        assert!(implies_elevation("runas.exe.", &[]));

        let base = std::env::temp_dir().join(format!("muse-f02-test-{}", std::process::id()));
        let bat_cwd = base.join("bat_cwd");
        let exe_cwd = base.join("exe_cwd");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(bat_cwd.join("sub")).expect("bat sub");
        std::fs::create_dir_all(exe_cwd.join("sub")).expect("exe sub");
        std::fs::write(bat_cwd.join("deploy.v2.bat"), b"bat").expect("seed deploy.v2.bat");
        std::fs::write(bat_cwd.join("sub").join("tool.bat"), b"bat").expect("seed tool.bat");
        std::fs::write(exe_cwd.join("sub").join("tool.exe"), b"exe").expect("seed tool.exe");
        let pathext = strings(&[".com", ".exe", ".bat", ".cmd"]);
        let meta = strings(&["a&b"]);

        let dot_in_stem = elevated_batch_refusal_with_env(
            "deploy.v2",
            &meta,
            true,
            Some(&bat_cwd),
            &[],
            &pathext,
        );
        let rel_with_cwd = elevated_batch_refusal_with_env(
            r".\sub\tool",
            &meta,
            true,
            Some(&bat_cwd),
            std::slice::from_ref(&exe_cwd),
            &pathext,
        );
        let rel_no_cwd = elevated_batch_refusal_with_env(
            r".\sub\tool",
            &meta,
            true,
            None,
            std::slice::from_ref(&exe_cwd),
            &pathext,
        );
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            dot_in_stem.is_some(),
            "dot-in-stem batch target must be refused: {dot_in_stem:?}"
        );
        assert!(
            rel_with_cwd.is_some(),
            "relative target resolving to .bat in cwd must be refused: {rel_with_cwd:?}"
        );
        assert!(
            rel_no_cwd.is_some(),
            "relative target without cwd must fail closed: {rel_no_cwd:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_kill_pid_tree_respects_recorded_start_time() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        let start = process_start_time(pid).expect("sleep start time");
        let survivors = kill_pid_tree(pid, Some(start.wrapping_add(1)));
        let still_alive = child.try_wait().expect("try_wait").is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(survivors.is_empty(), "mismatched root must not be scanned");
        assert!(
            still_alive,
            "kill_pid_tree must not kill a process whose start time mismatches"
        );
    }

    #[test]
    fn surviving_descendant_of_elevated_root_stays_classified_as_elevated() {
        let mut report = KillReport::default();
        let mut survivors = Vec::new();
        record_tree_survivors(&mut report, &mut survivors, &[(200, 999)], true);
        assert_eq!(report.elevated_pids, vec![200]);
        assert_eq!(report.elevated_survivors, 1);
        assert_eq!(report.stuck, 0);
        assert!(report.stuck_pids.is_empty());
        assert_eq!(survivors.len(), 1);
        assert!(survivors[0].elevated);
    }

    #[test]
    fn run_command_rejects_non_string_args() {
        assert_eq!(parse_command_args(None), Ok(Vec::new()));
        assert_eq!(
            parse_command_args(Some(&json!(["--version"]))),
            Ok(vec!["--version".to_string()])
        );
        assert!(parse_command_args(Some(&json!("--help"))).is_err());
        assert!(parse_command_args(Some(&json!(["ok", 42]))).is_err());
    }

    #[test]
    fn post_approval_computer_policy_rejects_downgrade_denylist_or_elevation_refusal() {
        let check = verify_post_approval_computer_policy;
        let ok_cfg = ComputerUseConfig {
            level: ComputerUseLevel::AskEveryAction,
            elevated_policy: ElevatedPolicy::Ask,
            denied_apps: Vec::new(),
            ..ComputerUseConfig::default()
        };
        assert!(check(&ok_cfg, true, Some(("notepad.exe", false)), 3, 3).is_ok());

        let off_cfg = ComputerUseConfig {
            level: ComputerUseLevel::Off,
            ..ok_cfg.clone()
        };
        assert!(check(&off_cfg, true, None, 3, 3).is_err());

        let obs_cfg = ComputerUseConfig {
            level: ComputerUseLevel::ObserveOnly,
            ..ok_cfg.clone()
        };
        assert!(check(&obs_cfg, true, None, 3, 3).is_err());

        let denied_cfg = ComputerUseConfig {
            denied_apps: strings(&["notepad"]),
            ..ok_cfg.clone()
        };
        assert!(check(&denied_cfg, true, Some(("notepad.exe", false)), 3, 3).is_err());

        let no_elev_cfg = ComputerUseConfig {
            elevated_policy: ElevatedPolicy::AlwaysRefuse,
            ..ok_cfg.clone()
        };
        assert!(check(&no_elev_cfg, true, Some(("netsh.exe", true)), 3, 3).is_err());

        assert!(check(&ok_cfg, true, None, 3, 4).is_err());
    }

    #[test]
    fn spawned_process_aborts_if_kill_switch_fired_during_launch() {
        assert!(should_abort_spawned_after_kill(4, 5));
        assert!(!should_abort_spawned_after_kill(4, 4));
    }

    #[test]
    fn windows_drive_relative_commands_cannot_bypass_guards() {
        assert!(command_is_denied(
            "C:powershell.exe",
            &strings(&["powershell.exe"])
        ));
        assert!(command_is_denied("C:cmd.exe.", &strings(&["cmd"])));
        assert!(implies_elevation("C:runas.exe", &[]));
        assert!(implies_elevation("C:gsudo.exe", &[]));
        assert!(!looks_absolute_windows(r"\tool"));
        assert!(!looks_absolute_windows("/tool"));
        assert!(looks_absolute_windows(r"C:\Windows\System32\whoami.exe"));
        assert!(looks_absolute_windows(r"\\server\share\tool.exe"));

        let base = std::env::temp_dir().join(format!("muse-a10-02-{}", std::process::id()));
        let bat_cwd = base.join("bat_cwd");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&bat_cwd).expect("bat cwd");
        std::fs::write(bat_cwd.join("whoami.bat"), b"bat").expect("seed whoami.bat");
        let pathext = strings(&[".com", ".exe", ".bat", ".cmd"]);
        let meta = strings(&["a&b"]);

        let drive_rel =
            elevated_batch_refusal_with_env("C:whoami", &meta, true, Some(&bat_cwd), &[], &pathext);
        let rooted_rel =
            elevated_batch_refusal_with_env(r"\whoami", &meta, true, Some(&bat_cwd), &[], &pathext);
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            drive_rel.is_some(),
            "Windows drive-relative command must fail closed: {drive_rel:?}"
        );
        assert!(
            rooted_rel.is_some(),
            "Windows rooted drive-relative command must fail closed: {rooted_rel:?}"
        );
    }

    #[test]
    fn post_approval_foreground_elevation_refuses_elevated_window_under_always_refuse() {
        let elevated_fg = ForegroundApp {
            pid: Some(1234),
            process_name: "cmd.exe".to_string(),
            elevated: true,
        };
        let normal_fg = ForegroundApp {
            elevated: false,
            ..elevated_fg.clone()
        };
        let check = check_post_approval_foreground_elevation;
        assert!(check(Some(&elevated_fg), ElevatedPolicy::AlwaysRefuse).is_err());
        assert!(check(Some(&elevated_fg), ElevatedPolicy::Ask).is_ok());
        assert!(check(Some(&elevated_fg), ElevatedPolicy::AlwaysAllow).is_ok());
        assert!(check(Some(&normal_fg), ElevatedPolicy::AlwaysRefuse).is_ok());
    }

    #[test]
    fn post_kill_launch_abort_names_surviving_elevated_and_stuck_pids() {
        let elev = KillReport {
            killed: 0,
            elevated_survivors: 1,
            stuck: 0,
            elevated_pids: vec![4242],
            stuck_pids: Vec::new(),
        };
        let elev_msg = format_post_kill_launch_abort(&elev);
        assert!(elev_msg.contains("kill switch"), "{elev_msg}");
        assert!(elev_msg.contains("4242"), "{elev_msg}");
        assert!(elev_msg.contains("elevated"), "{elev_msg}");

        let stuck = KillReport {
            killed: 0,
            elevated_survivors: 0,
            stuck: 1,
            elevated_pids: Vec::new(),
            stuck_pids: vec![7777],
        };
        let stuck_msg = format_post_kill_launch_abort(&stuck);
        assert!(stuck_msg.contains("7777"), "{stuck_msg}");
        assert!(stuck_msg.contains("stuck"), "{stuck_msg}");

        let clean = KillReport {
            killed: 1,
            ..KillReport::default()
        };
        let clean_msg = format_post_kill_launch_abort(&clean);
        assert!(clean_msg.contains("kill switch"), "{clean_msg}");
        assert!(!clean_msg.contains("elevated"), "{clean_msg}");
        assert!(!clean_msg.contains("stuck"), "{clean_msg}");
    }
}
