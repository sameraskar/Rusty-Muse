//! The shell owns update checks, never the page. One check shortly after
//! startup, then at most one every 24 hours while Rusty Muse sits in the tray or has
//! destroyed its window. A failed automatic check adds a six hour backoff, so a
//! broken endpoint cannot turn the ten minute tick into a retry loop. A manual
//! check from the tray always runs and always ends on a native dialog.
//!
//! The transport, the signature check and the installer come from
//! tauri-plugin-updater. The endpoint depends on the configured update channel
//! (`stable` reads `latest.json` from the latest release; `beta` reads
//! `beta-latest.json` from the rolling `beta-channel` prerelease). The public
//! key is pinned in `tauri.conf.json`, so a tampered installer is refused.
//! Only forward SemVer upgrades are offered (never downgrades). On Linux,
//! AppImage builds self-update when `APPIMAGE` is set; `.deb` installs show a
//! manual release-page notice instead.

use std::cmp::Ordering as CmpOrdering;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::config::UpdateChannel;
use crate::dialogs::{self, Choice};
use crate::state::AppCore;
use crate::{notify, windowing};

/// Stable manifest endpoint (unchanged, never touched by beta workflows).
pub const STABLE_ENDPOINT: &str =
    "https://github.com/sameraskar/rusty-muse/releases/latest/download/latest.json";
/// Beta manifest endpoint hosted on a dedicated non-latest rolling prerelease.
pub const BETA_ENDPOINT: &str =
    "https://github.com/sameraskar/rusty-muse/releases/download/beta-channel/beta-latest.json";

/// Returns the manifest URL for the selected update channel.
pub fn endpoint_for(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => STABLE_ENDPOINT,
        UpdateChannel::Beta => BETA_ENDPOINT,
    }
}

/// How Linux installs apply updates: only AppImage builds self-update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxUpdateMode {
    AutoInstallAppImage,
    ManualDebNotice,
}

#[cfg_attr(windows, allow(dead_code))]
pub fn linux_update_mode(appimage_env_present: bool) -> LinuxUpdateMode {
    if appimage_env_present {
        LinuxUpdateMode::AutoInstallAppImage
    } else {
        LinuxUpdateMode::ManualDebNotice
    }
}

/// Sanity check on the download URL returned by an unsigned manifest: must use
/// HTTPS on github.com under this repository's releases and match the running
/// OS artifact suffix.
pub fn is_valid_download_url(url: &Url, target_os: &str) -> bool {
    if url.scheme() != "https" || url.host_str() != Some("github.com") {
        return false;
    }
    let path = url.path();
    let repo_ok = path.starts_with("/sameraskar/rusty-muse/releases/download/")
        || path.starts_with("/sameraskar/Rusty-Muse/releases/download/");
    if !repo_ok {
        return false;
    }
    match target_os {
        "windows" => path.ends_with(".exe"),
        "linux" => path.ends_with(".AppImage"),
        _ => false,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
}

#[derive(Debug, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Alpha(String),
}

fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next()?;
    let (core, pre_str) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre_str {
        None => Vec::new(),
        Some(text) if !text.is_empty() => text
            .split('.')
            .map(|id| match id.parse::<u64>() {
                Ok(num) => PreId::Num(num),
                Err(_) => PreId::Alpha(id.to_string()),
            })
            .collect(),
        Some(_) => return None,
    };
    Some(ParsedSemver {
        major,
        minor,
        patch,
        pre,
    })
}

fn cmp_semver(a: &ParsedSemver, b: &ParsedSemver) -> CmpOrdering {
    match (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch)) {
        CmpOrdering::Equal => {}
        other => return other,
    }
    match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => return CmpOrdering::Equal,
        (true, false) => return CmpOrdering::Greater,
        (false, true) => return CmpOrdering::Less,
        (false, false) => {}
    }
    for (left, right) in a.pre.iter().zip(b.pre.iter()) {
        let ord = match (left, right) {
            (PreId::Num(l), PreId::Num(r)) => l.cmp(r),
            (PreId::Num(_), PreId::Alpha(_)) => CmpOrdering::Less,
            (PreId::Alpha(_), PreId::Num(_)) => CmpOrdering::Greater,
            (PreId::Alpha(l), PreId::Alpha(r)) => l.cmp(r),
        };
        if ord != CmpOrdering::Equal {
            return ord;
        }
    }
    a.pre.len().cmp(&b.pre.len())
}

/// Forward-only SemVer guard: returns true only when `candidate` is strictly
/// newer than `current`, preventing automatic downgrades across channels.
pub fn is_forward_semver(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cmp_semver(&cand, &cur) == CmpOrdering::Greater,
        _ => false,
    }
}

/// Switches the update channel and clears any dismissed version from the
/// previous channel so eligible updates on the new channel are offered.
pub fn switch_channel(app: &AppHandle, channel: UpdateChannel) {
    windowing::change_config(app, |config| {
        if config.update_channel != Some(channel) {
            config.update_channel = Some(channel);
            config.dismissed_version = None;
            config.dismissed_at = None;
        }
    });
    log::info!("update channel set to {channel:?}");
}

/// How often a successful automatic check repeats.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// A failed automatic check waits this long before it may try again.
pub const FAILURE_BACKOFF: Duration = Duration::from_secs(6 * 60 * 60);
/// A manual check slower than this shows its progress dialog.
const MANUAL_CHECK_GRACE: Duration = Duration::from_secs(1);
/// Long enough for the page to settle, short enough that a release is noticed.
const STARTUP_DELAY: Duration = Duration::from_secs(15);
const TICK: Duration = Duration::from_secs(10 * 60);

static CHECK_RUNNING: AtomicBool = AtomicBool::new(false);

/// What one check found. The installable update never leaves its thread.
enum Look {
    UpToDate,
    Available(Box<Update>),
    Failed(String),
}

/// The three outcomes without the payload, so the prompt each one earns can be
/// decided and tested apart from the updater and the dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookKind {
    UpToDate,
    Available,
    Failed,
}

/// The dialog a manual check ends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualPrompt {
    UpToDate,
    Offer,
    CouldNotCheck,
}

/// The only thing an automatic check may show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticPrompt {
    Silent,
    Offer,
}

/// Decides the manual dialog for an outcome. A manual check never falls back to
/// a toast: the user asked for an answer and gets one.
pub fn manual_prompt(kind: LookKind) -> ManualPrompt {
    match kind {
        LookKind::UpToDate => ManualPrompt::UpToDate,
        LookKind::Available => ManualPrompt::Offer,
        LookKind::Failed => ManualPrompt::CouldNotCheck,
    }
}

/// Decides whether an automatic check may speak at all. An update is the only
/// thing it says; a failure waits for the log and the next attempt.
pub fn automatic_prompt(kind: LookKind) -> AutomaticPrompt {
    match kind {
        LookKind::Available => AutomaticPrompt::Offer,
        LookKind::UpToDate | LookKind::Failed => AutomaticPrompt::Silent,
    }
}

/// One step of the Install path, in the order it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    StopTunnel,
    StopMcp,
    SaveReconnectMarker,
    DownloadAndInstall,
}

/// The ordered steps Install takes, given whether the tunnel was active.
/// The tunnel and the MCP bridge stop before anything is downloaded, so the
/// installer never meets a running `cloudflared` (A-11, Req 6.1). The
/// reconnect marker is saved only when there was a tunnel to reconnect
/// (Req 6.2).
pub fn install_plan(tunnel_was_active: bool) -> Vec<InstallStep> {
    let mut plan = vec![InstallStep::StopTunnel, InstallStep::StopMcp];
    if tunnel_was_active {
        plan.push(InstallStep::SaveReconnectMarker);
    }
    plan.push(InstallStep::DownloadAndInstall);
    plan
}

pub fn start(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(STARTUP_DELAY);
        loop {
            if due(&app) {
                check_automatic(&app);
            }
            thread::sleep(TICK);
        }
    });
}

/// Whether `offer` should save the reconnect marker before installing an update.
pub(crate) fn should_save_reconnect_marker(
    tunnel_active: bool,
    tunnel_enabled: bool,
    bridge_running: bool,
) -> bool {
    tunnel_active || (tunnel_enabled && bridge_running)
}

/// Action taken when a manual update check arrives while `CHECK_RUNNING` is set.
pub(crate) fn manual_check_when_running_action(update_window_exists: bool) -> &'static str {
    if update_window_exists {
        "focus_existing"
    } else {
        "tell_already_checking"
    }
}

/// Tray: Check for updates. Always answers with a native dialog.
pub fn check_from_menu(app: &AppHandle) {
    if CHECK_RUNNING.swap(true, Ordering::SeqCst) {
        let existing = app.get_webview_window(crate::update_ui::UPDATE_WINDOW_LABEL);
        if manual_check_when_running_action(existing.is_some()) == "focus_existing" {
            if let Some(window) = existing {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
                log::info!("manual update check focused existing update popup");
                return;
            }
        }
        log::info!("a manual update check arrived while one is running");
        let _ = thread::spawn(|| {
            dialogs::tell(
                "Rusty Muse updates",
                "Rusty Muse is already checking for updates. The answer arrives on its own.",
            );
        });
        return;
    }
    check_manually(app.clone());
}

/// True when an automatic check is allowed and the last one is old enough.
/// The 24 hour cadence runs from the last successful look; a failed attempt
/// holds the next automatic try back by six hours on top of it.
pub fn is_due(
    enabled: bool,
    last_check: Option<&str>,
    last_failure: Option<&str>,
    now: u64,
) -> bool {
    if !enabled {
        return false;
    }
    if let Some(failed) = last_failure.and_then(stamp) {
        if now.saturating_sub(failed) < FAILURE_BACKOFF.as_secs() {
            return false;
        }
    }
    match last_check.and_then(stamp) {
        Some(last) => now.saturating_sub(last) >= CHECK_INTERVAL.as_secs(),
        None => true,
    }
}

fn due(app: &AppHandle) -> bool {
    let config = app.state::<AppCore>().config_snapshot();
    let now = now_epoch();
    is_due(
        config.update_check_enabled,
        config.last_update_check.as_deref(),
        config.last_update_failure.as_deref(),
        now,
    )
}

fn check_automatic(app: &AppHandle) {
    if CHECK_RUNNING.swap(true, Ordering::SeqCst) {
        log::info!("the ten minute tick found a check already running, skipping it");
        return;
    }
    let handle = app.clone();
    thread::spawn(move || {
        let look = look(&handle);
        record(&handle, &look, CheckSource::Automatic);
        log_one_line(&look, "automatic");
        let kind = look.kind();
        if let Look::Available(update) = look {
            if automatic_prompt(kind) == AutomaticPrompt::Offer
                && !put_off(&handle, &update.version)
            {
                offer(&handle, *update);
            }
        }
        CHECK_RUNNING.store(false, Ordering::SeqCst);
    });
}

/// One manual check, with a native answer for every ending. The check itself
/// runs on the worker thread; this thread only owns the feedback so the two
/// dialogs can arrive in order.
fn check_manually(app: AppHandle) {
    thread::spawn(move || {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        let finished = Arc::new(AtomicBool::new(false));

        let worker = {
            let app = app.clone();
            thread::spawn(move || {
                let look = look(&app);
                record(&app, &look, CheckSource::Manual);
                log_one_line(&look, "manual");
                let _ = done_tx.send(());
                // The progress dialog needs a moment to go away, or the two
                // would stack. The check is over either way.
                let _ = ack_rx.recv_timeout(Duration::from_secs(60));
                let retry = present(&app, look);
                if retry {
                    // The running flag stays set across a Retry so the ten
                    // minute tick cannot start a parallel check or a second
                    // dialog (B14).
                    check_manually(app);
                } else {
                    CHECK_RUNNING.store(false, Ordering::SeqCst);
                }
            })
        };

        match done_rx.recv_timeout(MANUAL_CHECK_GRACE) {
            Ok(()) => {
                let _ = ack_tx.send(());
            }
            Err(RecvTimeoutError::Timeout) => {
                let waiter_finished = finished.clone();
                thread::spawn(move || {
                    let _ = done_rx.recv();
                    waiter_finished.store(true, Ordering::SeqCst);
                });
                dialogs::checking(
                    "Rusty Muse updates",
                    "Checking for updates",
                    "Rusty Muse is asking the release server. The answer comes in a moment.",
                    &finished,
                );
                finished.store(true, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(250));
                let _ = ack_tx.send(());
            }
            Err(RecvTimeoutError::Disconnected) => {
                // The worker is gone and with it the only code that cleared the
                // flag. Clear it here so a dead manual check cannot block every
                // later one, including the automatic cadence (B14).
                CHECK_RUNNING.store(false, Ordering::SeqCst);
                let _ = ack_tx.send(());
            }
        }
        let _ = worker.join();
    });
}

/// Shows the manual answer the outcome earns. Returns true when the user asked
/// for a retry, so the caller can run the next check.
fn present(app: &AppHandle, look: Look) -> bool {
    match manual_prompt(look.kind()) {
        ManualPrompt::UpToDate => {
            dialogs::tell(
                "Rusty Muse updates",
                &format!(
                    "You are up to date. Rusty Muse {} is the newest version.",
                    app.package_info().version
                ),
            );
            false
        }
        ManualPrompt::Offer => {
            if let Look::Available(update) = look {
                offer(app, *update);
            }
            false
        }
        ManualPrompt::CouldNotCheck => {
            let reason = match look {
                Look::Failed(reason) => plain(&reason),
                _ => "The release server did not answer.".to_string(),
            };
            let retry = dialogs::ask_retry(
                "Rusty Muse updates",
                &format!("Could not check for updates. {reason}"),
            );
            if retry {
                log::info!("the user asked to retry the update check");
            }
            retry
        }
    }
}

fn look(app: &AppHandle) -> Look {
    let channel = app
        .state::<AppCore>()
        .config_snapshot()
        .effective_update_channel();
    let endpoint_str = endpoint_for(channel);
    let endpoint = match Url::parse(endpoint_str) {
        Ok(url) => url,
        Err(error) => {
            return Look::Failed(format!("invalid update endpoint ({error})"));
        }
    };
    let updater = match app
        .updater_builder()
        .endpoints(vec![endpoint])
        .and_then(|builder| builder.build())
    {
        Ok(updater) => updater,
        Err(error) => {
            return Look::Failed(format!("the updater is not available ({error})"));
        }
    };
    let current = app.package_info().version.to_string();
    match tauri::async_runtime::block_on(updater.check()) {
        Ok(None) => Look::UpToDate,
        Ok(Some(update)) => {
            if !is_forward_semver(&current, &update.version) {
                log::info!(
                    "ignoring non-forward update candidate {} (current {current}, channel {channel:?})",
                    update.version
                );
                Look::UpToDate
            } else if !is_valid_download_url(&update.download_url, std::env::consts::OS) {
                log::warn!(
                    "refused update {} with unexpected download URL {}",
                    update.version,
                    update.download_url
                );
                Look::Failed("The update manifest contained an unexpected download URL.".into())
            } else {
                Look::Available(Box::new(update))
            }
        }
        Err(error) => Look::Failed(failure_reason(&error.to_string())),
    }
}

/// The one line a failed manual check shows. It starts with a capital because
/// the dialog puts it in a sentence of its own.
fn failure_reason(error: &str) -> String {
    format!("Could not reach the release server ({error})")
}

/// What a finished check means for the automatic cadence. A manual check is the
/// user doing the work, so it never delays the next automatic one (B15).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum CheckSource {
    Automatic,
    Manual,
}

/// Whether a finished look holds the next automatic check back. Only a failure
/// of the automatic cadence itself does; a manual failure is the user watching
/// the answer, and arming the backoff would make the next automatic check wait
/// six hours for no reason (B15).
fn arms_backoff(look: &Look, source: CheckSource) -> bool {
    matches!(look, Look::Failed(_)) && source == CheckSource::Automatic
}

/// Updates the cadence stamps. A failed automatic check arms the six hour
/// backoff; a failed manual check does not (B15).
fn record(app: &AppHandle, look: &Look, source: CheckSource) {
    let now = now_epoch().to_string();
    let arm = arms_backoff(look, source);
    windowing::change_config(app, |config| match look {
        Look::Failed(_) => {
            if arm {
                config.last_update_failure = Some(now);
            }
        }
        Look::UpToDate | Look::Available(_) => {
            config.last_update_check = Some(now);
            config.last_update_failure = None;
        }
    });
}

/// One line per attempt, success or failure, so the log shows the cadence
/// without repeating what the loop already says.
fn log_one_line(look: &Look, source: &str) {
    match look {
        Look::UpToDate => log::info!("{source} update check: up to date"),
        Look::Failed(reason) => log::warn!("{source} update check: failed ({reason})"),
        Look::Available(update) => {
            log::info!("{source} update check: {} available", update.version)
        }
    }
}

fn offer(app: &AppHandle, update: Update) {
    let version = update.version.clone();
    let notes = update.body.clone().unwrap_or_default();
    if !is_valid_download_url(&update.download_url, std::env::consts::OS) {
        log::warn!("refused update {version} due to invalid download URL");
        dialogs::tell(
            "Rusty Muse updates",
            "The update download URL was rejected by Rusty Muse's safety check.",
        );
        return;
    }

    #[cfg(target_os = "linux")]
    {
        let appimage_present = std::env::var_os("APPIMAGE").is_some();
        if linux_update_mode(appimage_present) == LinuxUpdateMode::ManualDebNotice {
            let channel = app
                .state::<AppCore>()
                .config_snapshot()
                .effective_update_channel();
            let offer_data = crate::update_ui::UpdateOffer {
                version: version.clone(),
                current_version: app.package_info().version.to_string(),
                channel: format!("{channel:?}").to_lowercase(),
                notes: notes.clone(),
                manual_only: true,
                release_url: release_notes_url(&version),
            };
            let choice = crate::update_ui::ask_update(app, offer_data).unwrap_or_else(|| {
                if dialogs::ask_manual_update(&version, &notes) {
                    Choice::Install
                } else {
                    Choice::Later
                }
            });
            if matches!(choice, Choice::Install | Choice::Notes) {
                let url = release_notes_url(&version);
                log::info!("opening release download page for .deb update {version}");
                if let Err(error) =
                    tauri_plugin_opener::OpenerExt::opener(app).open_url(url, None::<&str>)
                {
                    log::warn!("could not open the release page: {error}");
                    notify::toast(
                        app,
                        "Rusty Muse updates",
                        &format!("Could not open the release page: {error}"),
                    );
                }
            } else {
                windowing::change_config(app, |config| {
                    config.dismissed_version = Some(version.clone());
                    config.dismissed_at = Some(now_epoch().to_string());
                });
                log::info!("manual update notice for {version} dismissed");
            }
            return;
        }
    }

    let channel = app
        .state::<AppCore>()
        .config_snapshot()
        .effective_update_channel();
    let offer_data = crate::update_ui::UpdateOffer {
        version: version.clone(),
        current_version: app.package_info().version.to_string(),
        channel: format!("{channel:?}").to_lowercase(),
        notes: notes.clone(),
        manual_only: false,
        release_url: release_notes_url(&version),
    };
    let decision = crate::update_ui::ask_update(app, offer_data)
        .unwrap_or_else(|| dialogs::ask_install_update(&version, &notes));
    match decision {
        Choice::Install => {
            log::info!("installing update {version}");
            let cfg = app.state::<AppCore>().config_snapshot();
            let was_active = should_save_reconnect_marker(
                crate::tunnel::is_active(),
                cfg.tunnel_enabled,
                crate::mcp_server::status().0,
            );
            for step in install_plan(was_active) {
                match step {
                    InstallStep::StopTunnel => crate::tunnel::stop(),
                    InstallStep::StopMcp => {
                        crate::mcp_server::stop();
                        crate::hotkeys::sync_kill_switch_hotkey(app, false);
                    }
                    InstallStep::SaveReconnectMarker => {
                        windowing::change_config(app, |config| {
                            config.tunnel_reconnect_pending = Some(version.clone());
                        });
                    }
                    InstallStep::DownloadAndInstall => {
                        if let Err(error) = download_and_install(&update) {
                            log::warn!("could not install update {version}: {error}");
                            // Nothing was replaced, so put the bridge back the way the
                            // settings say and drop the marker for a reconnect that
                            // will not be needed.
                            if was_active {
                                windowing::change_config(app, |config| {
                                    config.tunnel_reconnect_pending = None;
                                });
                            }
                            crate::mcp_server::reconcile(app);
                            log::info!("MCP bridge restored after the failed update");
                            let message = format!(
                                "The update could not be installed. {}",
                                plain(&error.to_string())
                            );
                            dialogs::tell("Rusty Muse updates", &message);
                            return;
                        }
                    }
                }
            }
            log::info!("update {version} installed");
            #[cfg(target_os = "linux")]
            app.restart();
        }
        Choice::Later => {
            windowing::change_config(app, |config| {
                config.dismissed_version = Some(version.clone());
                config.dismissed_at = Some(now_epoch().to_string());
            });
            log::info!("update {version} put off by the user");
        }
        Choice::Notes => {
            let url = release_notes_url(&version);
            log::info!("opening the release notes for {version}");
            if let Err(error) =
                tauri_plugin_opener::OpenerExt::opener(app).open_url(url, None::<&str>)
            {
                log::warn!("could not open the release notes: {error}");
                notify::toast(
                    app,
                    "Rusty Muse updates",
                    &format!("Could not open the notes: {error}"),
                );
            }
        }
    }
}

/// Downloads the update and hands it to the installer, logging progress in
/// quarters.
fn download_and_install(update: &Update) -> Result<(), tauri_plugin_updater::Error> {
    let downloaded = AtomicU64::new(0);
    let last_bucket = AtomicU8::new(0);
    tauri::async_runtime::block_on(update.download_and_install(
        |chunk, total| {
            let seen = downloaded.fetch_add(chunk as u64, Ordering::Relaxed) + chunk as u64;
            if let Some(total) = total.filter(|total| *total > 0) {
                let pct = ((seen.saturating_mul(100)) / total).min(100) as u8;
                let bucket = pct / 25;
                let prev = last_bucket.load(Ordering::Relaxed);
                if bucket > prev
                    && last_bucket
                        .compare_exchange(prev, bucket, Ordering::SeqCst, Ordering::Relaxed)
                        .is_ok()
                {
                    log::info!("update download progress: {}%", bucket * 25);
                }
            }
        },
        || log::info!("update downloaded, the installer takes over"),
    ))
}

fn put_off(app: &AppHandle, version: &str) -> bool {
    let dismissed = app.state::<AppCore>().config_snapshot().dismissed_version;
    dismissed.as_deref() == Some(version)
}

fn release_notes_url(version: &str) -> String {
    format!("https://github.com/sameraskar/rusty-muse/releases/tag/v{version}")
}

/// The first line of a technical error, capped, so a dialog stays readable.
fn plain(reason: &str) -> String {
    let first = reason.lines().next().unwrap_or(reason).trim();
    let capped: String = first.chars().take(300).collect();
    if capped.is_empty() {
        "The release server did not answer.".to_string()
    } else {
        capped
    }
}

fn stamp(text: &str) -> Option<u64> {
    text.parse::<u64>().ok()
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

impl Look {
    fn kind(&self) -> LookKind {
        match self {
            Look::UpToDate => LookKind::UpToDate,
            Look::Available(_) => LookKind::Available,
            Look::Failed(_) => LookKind::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn ago(seconds: u64) -> String {
        NOW.saturating_sub(seconds).to_string()
    }

    #[test]
    fn a_check_is_due_at_twenty_four_hours_and_not_before() {
        let day = CHECK_INTERVAL.as_secs();
        assert!(is_due(true, None, None, NOW), "a first run is due");
        assert!(!is_due(true, Some(&ago(day - 1)), None, NOW));
        assert!(is_due(true, Some(&ago(day)), None, NOW));
        assert!(is_due(true, Some(&ago(day * 3)), None, NOW));
    }

    #[test]
    fn the_toggle_off_means_never_and_a_bad_stamp_means_now() {
        assert!(!is_due(false, None, None, NOW));
        assert!(is_due(true, Some("0"), None, NOW));
        assert!(is_due(true, Some("not a timestamp"), None, NOW));
    }

    #[test]
    fn a_failed_check_holds_the_next_automatic_try_for_six_hours() {
        let backoff = FAILURE_BACKOFF.as_secs();
        assert_eq!(backoff, 6 * 60 * 60);
        // A failure right after a successful look: six hours is the floor.
        assert!(!is_due(true, Some(&ago(60)), Some(&ago(1)), NOW));
        assert!(!is_due(true, Some(&ago(60)), Some(&ago(backoff - 1)), NOW));
        // The 24 hour cadence still runs from the last success.
        assert!(!is_due(true, Some(&ago(backoff)), Some(&ago(backoff)), NOW));
        // Both clocks have to run out: six hours alone is not enough.
        let day = CHECK_INTERVAL.as_secs();
        assert!(!is_due(true, Some(&ago(day)), Some(&ago(backoff - 1)), NOW));
        assert!(is_due(true, Some(&ago(day)), Some(&ago(backoff)), NOW));
        assert!(is_due(
            true,
            Some(&ago(25 * 60 * 60)),
            Some(&ago(backoff)),
            NOW
        ));
    }

    #[test]
    fn a_failure_does_not_slow_a_successful_cadence_forever() {
        let day = CHECK_INTERVAL.as_secs();
        assert!(is_due(true, Some(&ago(day)), Some(&ago(day)), NOW));
        assert!(is_due(true, None, Some(&ago(day)), NOW));
        assert!(!is_due(true, None, Some(&ago(60)), NOW));
    }

    #[test]
    fn a_manual_check_shows_a_dialog_for_every_outcome() {
        assert_eq!(manual_prompt(LookKind::UpToDate), ManualPrompt::UpToDate);
        assert_eq!(manual_prompt(LookKind::Available), ManualPrompt::Offer);
        assert_eq!(manual_prompt(LookKind::Failed), ManualPrompt::CouldNotCheck);
    }

    #[test]
    fn an_automatic_check_is_quiet_unless_an_update_exists() {
        assert_eq!(
            automatic_prompt(LookKind::UpToDate),
            AutomaticPrompt::Silent
        );
        assert_eq!(automatic_prompt(LookKind::Failed), AutomaticPrompt::Silent);
        assert_eq!(
            automatic_prompt(LookKind::Available),
            AutomaticPrompt::Offer
        );
    }

    #[test]
    fn a_plain_reason_keeps_the_first_line_and_stays_short() {
        assert_eq!(
            plain("Could not reach the release server (timed out)\nstack: more"),
            "Could not reach the release server (timed out)"
        );
        assert_eq!(plain(""), "The release server did not answer.");
        assert!(plain(&"x".repeat(900)).chars().count() <= 300);
    }

    #[test]
    fn a_failed_look_starts_with_a_capital() {
        assert_eq!(
            failure_reason("timed out"),
            "Could not reach the release server (timed out)"
        );
    }

    #[test]
    fn only_an_automatic_failure_arms_the_backoff() {
        let failed = Look::Failed("offline".into());
        assert!(arms_backoff(&failed, CheckSource::Automatic));
        assert!(!arms_backoff(&failed, CheckSource::Manual));
        assert!(!arms_backoff(&Look::UpToDate, CheckSource::Automatic));
        assert!(!arms_backoff(&Look::UpToDate, CheckSource::Manual));
    }

    #[test]
    fn release_notes_point_at_the_release_tag() {
        assert_eq!(
            release_notes_url("1.1.0"),
            "https://github.com/sameraskar/rusty-muse/releases/tag/v1.1.0"
        );
    }

    #[test]
    fn update_channel_endpoints_are_separate() {
        assert_eq!(endpoint_for(UpdateChannel::Stable), STABLE_ENDPOINT);
        assert_eq!(endpoint_for(UpdateChannel::Beta), BETA_ENDPOINT);
        assert!(STABLE_ENDPOINT.ends_with("/latest.json"));
        assert!(BETA_ENDPOINT.contains("/beta-channel/beta-latest.json"));
    }

    #[test]
    fn download_url_sanity_check_enforces_origin_and_extension() {
        let win_ok = Url::parse(
            "https://github.com/sameraskar/Rusty-Muse/releases/download/v1.2.0-beta.2/Rusty-Muse-1.2.0-beta.2-Windows-x64-setup.exe",
        )
        .unwrap();
        let lin_ok = Url::parse(
            "https://github.com/sameraskar/rusty-muse/releases/download/v1.2.0-beta.2/Rusty-Muse-1.2.0-beta.2-Linux-x64.AppImage",
        )
        .unwrap();
        let bad_host =
            Url::parse("https://evil.example/sameraskar/rusty-muse/releases/download/v1.2.0/a.exe")
                .unwrap();
        let bad_http =
            Url::parse("http://github.com/sameraskar/rusty-muse/releases/download/v1.2.0/a.exe")
                .unwrap();

        assert!(is_valid_download_url(&win_ok, "windows"));
        assert!(!is_valid_download_url(&win_ok, "linux"));
        assert!(is_valid_download_url(&lin_ok, "linux"));
        assert!(!is_valid_download_url(&lin_ok, "windows"));
        assert!(!is_valid_download_url(&bad_host, "windows"));
        assert!(!is_valid_download_url(&bad_http, "windows"));
    }

    #[test]
    fn stable_and_beta_download_urls_pass_the_safety_check() {
        // Stable keeps the bundler names, beta renames its assets; latest.json
        // and beta-latest.json both point at one of these shapes.
        let cases = [
            (
                "https://github.com/sameraskar/rusty-muse/releases/download/v1.2.0/Muse_1.2.0_x64-setup.exe",
                "windows",
                true,
            ),
            (
                "https://github.com/sameraskar/rusty-muse/releases/download/v1.2.0/Muse_1.2.0_amd64.AppImage",
                "linux",
                true,
            ),
            (
                "https://github.com/sameraskar/Rusty-Muse/releases/download/v1.2.0/Muse_1.2.0_x64-setup.exe",
                "windows",
                true,
            ),
            (
                "https://github.com/sameraskar/Rusty-Muse/releases/download/v1.2.0-beta.5/Rusty-Muse-1.2.0-beta.5-Windows-x64-setup.exe",
                "windows",
                true,
            ),
            (
                "https://github.com/sameraskar/Rusty-Muse/releases/download/v1.2.0-beta.5/Rusty-Muse-1.2.0-beta.5-Linux-x64.AppImage",
                "linux",
                true,
            ),
            // A deb cannot replace itself, so it is never an update target.
            (
                "https://github.com/sameraskar/Rusty-Muse/releases/download/v1.2.0/Muse_1.2.0_amd64.deb",
                "linux",
                false,
            ),
            (
                "https://github.com/sameraskar/rusty-muse/releases/download/v1.2.0/Muse_1.2.0_x64-setup.exe",
                "linux",
                false,
            ),
            (
                "https://github.com/sameraskar/rusty-muse/releases/download/v1.2.0/Muse_1.2.0_amd64.AppImage",
                "windows",
                false,
            ),
        ];
        for (raw, os, expected) in cases {
            let url = Url::parse(raw).unwrap();
            assert_eq!(is_valid_download_url(&url, os), expected, "{os}: {raw}");
        }
    }

    #[test]
    fn linux_update_mode_only_auto_installs_appimage() {
        assert_eq!(
            linux_update_mode(true),
            LinuxUpdateMode::AutoInstallAppImage
        );
        assert_eq!(linux_update_mode(false), LinuxUpdateMode::ManualDebNotice);
    }

    #[test]
    fn semver_guard_allows_only_forward_upgrades() {
        assert!(is_forward_semver("1.2.0-beta.1", "1.2.0-beta.2"));
        assert!(is_forward_semver("1.2.0-beta.2", "1.2.0-beta.10"));
        assert!(is_forward_semver("1.2.0-beta.2", "1.2.0"));
        assert!(is_forward_semver("1.1.6", "1.2.0-beta.1"));
        assert!(!is_forward_semver("1.2.0-beta.2", "1.1.6"));
        assert!(!is_forward_semver("1.2.0-beta.2", "1.2.0-beta.1"));
        assert!(!is_forward_semver("1.2.0-beta.2", "1.2.0-beta.2"));
        assert!(!is_forward_semver("1.2.0", "1.2.0-beta.3"));
        assert!(!is_forward_semver("bad", "1.2.0"));
    }

    #[test]
    fn install_stops_the_bridge_first_and_marks_only_an_active_tunnel() {
        // Feature: beta5-audit-fixes, Property 6: Reconnect marker is set iff a tunnel was active
        // **Validates: Requirements 6.1, 6.2**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let was_active = rng.coin();
            let plan = install_plan(was_active);
            let at = |step: InstallStep| plan.iter().position(|s| *s == step);
            assert_eq!(plan.last(), Some(&InstallStep::DownloadAndInstall));
            let install = plan.len() - 1;
            let tunnel = at(InstallStep::StopTunnel);
            let mcp = at(InstallStep::StopMcp);
            assert!(tunnel.is_some_and(|i| i < install), "{plan:?}");
            assert!(mcp.is_some_and(|i| i < install), "{plan:?}");
            let marker = at(InstallStep::SaveReconnectMarker);
            assert_eq!(marker.is_some(), was_active, "{plan:?}");
            assert!(!marker.is_some_and(|i| i >= install), "{plan:?}");
        });
    }

    #[test]
    fn reconnect_marker_saved_when_tunnel_enabled_even_in_error_phase() {
        assert!(should_save_reconnect_marker(false, true, true));
        assert!(should_save_reconnect_marker(true, false, true));
        assert!(!should_save_reconnect_marker(false, false, true));
        assert!(!should_save_reconnect_marker(false, true, false));
    }

    #[test]
    fn manual_check_focuses_open_update_window() {
        assert_eq!(manual_check_when_running_action(true), "focus_existing");
        assert_eq!(
            manual_check_when_running_action(false),
            "tell_already_checking"
        );
    }
}
