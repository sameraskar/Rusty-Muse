//! The shell owns update checks, never the page. One check shortly after
//! startup, then at most one every 24 hours while Rusty Muse sits in the tray or has
//! destroyed its window. A failed automatic check adds a six hour backoff, so a
//! broken endpoint cannot turn the ten minute tick into a retry loop. A manual
//! check from the tray always runs and always ends on a native dialog.
//!
//! The transport, the signature check and the installer come from
//! tauri-plugin-updater. The endpoint is the latest GitHub release manifest and
//! the public key is pinned in tauri.conf.json, so a tampered installer is
//! refused. A tampered manifest can only point at a file signed with that key,
//! which may be an older release.

#![cfg_attr(target_os = "linux", allow(dead_code, unused_imports))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::dialogs::{self, Choice};
use crate::state::AppCore;
use crate::{notify, windowing};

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

/// Tray: Check for updates. Always answers with a native dialog.
pub fn check_from_menu(app: &AppHandle) {
    let _ = app;
    // Linux beta: no update manifest exists for Linux yet, so the check would
    // only report the missing platform entry. Say so plainly instead.
    #[cfg(target_os = "linux")]
    {
        log::info!("manual update check skipped: updates are not wired for the Linux beta build");
        thread::spawn(|| {
            dialogs::tell(
                "Rusty Muse updates",
                "Updates are not wired for this Linux beta build yet. Install a new package when one is published.",
            );
        });
    }
    #[cfg(windows)]
    {
        if CHECK_RUNNING.swap(true, Ordering::SeqCst) {
            log::info!("a manual update check arrived while one is running");
            dialogs::tell(
                "Rusty Muse updates",
                "Rusty Muse is already checking for updates. The answer arrives on its own.",
            );
            return;
        }
        check_manually(app.clone());
    }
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
    let updater = match app.updater() {
        Ok(updater) => updater,
        Err(error) => {
            return Look::Failed(format!("the updater is not available ({error})"));
        }
    };
    match tauri::async_runtime::block_on(updater.check()) {
        Ok(None) => Look::UpToDate,
        Ok(Some(update)) => Look::Available(Box::new(update)),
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
    match dialogs::ask_install_update(&version, &notes) {
        Choice::Install => {
            log::info!("installing update {version}");
            let result = tauri::async_runtime::block_on(update.download_and_install(
                |_chunk, _total| {},
                || log::info!("update downloaded, the installer takes over"),
            ));
            if let Err(error) = result {
                log::warn!("could not install update {version}: {error}");
                let message = format!(
                    "The update could not be installed. {}",
                    plain(&error.to_string())
                );
                dialogs::tell("Rusty Muse updates", &message);
                return;
            }
            // On Windows the plugin launches the installer and ends the
            // process, so there is nothing to do after this point.
            log::info!("update {version} installed");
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
}
