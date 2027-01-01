use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use tauri::Url;

use crate::config::Config;

pub const WINDOW_LABEL: &str = "main";
pub const START_URL: &str = "https://muse.ai";

/// How many completed muse.ai urls are kept for a crash rebuild (N2). The last
/// entry is the rebuild target.
const MAX_RECORDED_URLS: usize = 20;
static LAST_MUSE_URLS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A page a crash or destroy rebuild may go back to: https on a muse.ai host
/// only. Checked when a url is recorded and again before the rebuild opens it
/// (P9, 1.1.5).
pub fn is_restorable_muse_url(url: &Url) -> bool {
    url.scheme() == "https" && crate::navigation::is_muse_host(url.host_str().unwrap_or_default())
}

/// Passed by the autostart entry so a launch from the registry is known to be
/// an automatic one.
pub const AUTOSTART_ARG: &str = "--autostart";

/// Where the shell is in its life cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Visible,
    /// Minimized to the taskbar: the webview is suspended but the window still
    /// exists and is not hidden, so no destroy clock runs (B8).
    Minimized,
    HiddenSuspended,
    /// The destroy has been asked for but the window may still exist. Kept
    /// separate from `Destroyed` so a summon in between can never race a
    /// half dead window.
    Destroying,
    Destroyed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Summon,
    Hide,
    Threshold,
    Minimize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Show,
    Focus,
    Resume,
    Suspend,
    HideWindow,
    Destroy,
    Recreate,
}

/// Where a window that has to be rebuilt lands. A rebuild is not a summon: a
/// window the user left hidden or minimized comes back the way it was, instead
/// of appearing on top of whatever they are doing (N2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebuildTarget {
    Visible,
    Minimized,
    Hidden,
}

/// The state a rebuilt window comes back in, read from the phase it was in
/// before it was lost. A window lost while already destroyed never showed at
/// all (an automatic start into the tray), so it comes back hidden, and a window
/// lost while a destroy was in flight was hidden when that destroy started.
pub fn rebuild_target(previous: Phase) -> RebuildTarget {
    match previous {
        Phase::Visible => RebuildTarget::Visible,
        Phase::Minimized => RebuildTarget::Minimized,
        Phase::HiddenSuspended | Phase::Destroying | Phase::Destroyed => RebuildTarget::Hidden,
    }
}

/// The whole weight design is this function. It is pure so it can be tested
/// without a WebView, and it owns the phase of the state machine. The exceptions
/// are named: `windowing.rs` sets the phase directly where only the live window
/// can say what happened, namely a window built, a close that landed, a failed
/// close that is retried, and a window lost to a WebView2 process failure.
pub fn decide(phase: Phase, event: Event, destroy_enabled: bool) -> (Phase, Vec<Action>) {
    use Action::*;
    use Event::*;
    use Phase::*;

    match (phase, event) {
        (Visible, Summon) => (Visible, vec![Show, Focus]),
        // The window has to be hidden before TrySuspend is requested: WebView2
        // refuses to suspend a visible controller.
        (Visible, Hide) => (HiddenSuspended, vec![HideWindow, Suspend]),
        (Visible, Threshold) => (Visible, Vec::new()),
        // Minimize is not hide: the window stays where the user left it, the
        // taskbar button stays, and no destroy clock starts (B8).
        (Visible, Minimize) => (Minimized, vec![Suspend]),
        (Minimized, Minimize) => (Minimized, Vec::new()),
        (Minimized, Summon) => (Visible, vec![Resume, Show, Focus]),
        (Minimized, Hide) => (HiddenSuspended, vec![HideWindow, Suspend]),
        (Minimized, Threshold) => (Minimized, Vec::new()),
        (HiddenSuspended, Minimize) => (HiddenSuspended, Vec::new()),
        (HiddenSuspended, Summon) => (Visible, vec![Resume, Show, Focus]),
        (HiddenSuspended, Hide) => (HiddenSuspended, Vec::new()),
        (HiddenSuspended, Threshold) => {
            if destroy_enabled {
                (Destroying, vec![Destroy])
            } else {
                (HiddenSuspended, Vec::new())
            }
        }
        // A summon while the destroy is in flight must not be lost. Recreate
        // shows the existing window if it is still alive and builds a new one
        // only when the destroy really completed.
        (Destroying, Summon) => (Visible, vec![Recreate]),
        (Destroying, Hide) => (Destroying, Vec::new()),
        (Destroying, Threshold) => (Destroying, Vec::new()),
        (Destroying, Minimize) => (Destroying, Vec::new()),
        (Destroyed, Summon) => (Visible, vec![Recreate]),
        (Destroyed, Hide) => (Destroyed, Vec::new()),
        (Destroyed, Threshold) => (Destroyed, Vec::new()),
        (Destroyed, Minimize) => (Destroyed, Vec::new()),
    }
}

pub struct Paths {
    pub profile_gpu_on: PathBuf,
    pub profile_gpu_off: PathBuf,
    pub config_file: PathBuf,
}

pub struct AppCore {
    pub paths: Paths,
    pub downloads_dir: PathBuf,
    pub config: Mutex<Config>,
    pub phase: Mutex<Phase>,
    pub hidden_since: Mutex<Option<Instant>>,
    /// Set right before a deliberate window destroy so the close handler lets it through.
    pub destroy_allowed: AtomicBool,
    /// True from `CloseRequested` (or crash `window.destroy()`) until
    /// `WindowEvent::Destroyed` fires, closing the race where a summon sees
    /// the dying window still registered after `destroy_allowed` was taken.
    pub destroy_closing: AtomicBool,
    /// True when `rebuild_after_process_failure` already spawned its own
    /// `rebuild_window` thread, so `WindowEvent::Destroyed` does not spawn a second one.
    pub crash_rebuilding: AtomicBool,
    /// A summon that arrived while a destroy was in flight. The destroyed event
    /// rebuilds the window once the old one has really gone (B12, N1).
    pub summon_pending: AtomicBool,
    /// Why a window lost while it was alive has to come back. Set with
    /// `rebuild_pending` so the new window lands where the old one was (N2).
    pub rebuild_target: Mutex<Option<RebuildTarget>>,
    /// Set when a window was lost without being closed on purpose, so the
    /// destroyed event knows to build it again (N3).
    pub rebuild_pending: AtomicBool,
}

impl AppCore {
    pub fn config_snapshot(&self) -> Config {
        self.config.lock().expect("config lock").clone()
    }

    /// Reads, changes and writes the config as one step under one lock, so two
    /// changes made at the same moment cannot overwrite each other.
    pub fn update_config<T>(
        &self,
        change: impl FnOnce(&mut Config) -> T,
    ) -> (T, std::io::Result<()>) {
        let (result, saved, dropped_ids) = {
            let mut config = self.config.lock().expect("config lock");
            let result = change(&mut config);
            let pending_ids =
                if config.computer_use.level != crate::config::ComputerUseLevel::TrustedChat {
                    config
                        .computer_use
                        .trusted_chats
                        .iter()
                        .map(|session| session.id.clone())
                        .collect()
                } else {
                    Vec::new()
                };
            let dropped = config.sanitize();
            if dropped > 0 {
                crate::audit::record(
                    "computer_use",
                    "drop_trusted_chats",
                    "allowed",
                    &format!("{dropped} token(s)"),
                    "level is not Trusted chat",
                );
            }
            let saved = crate::config::save(&self.paths.config_file, &config);
            (result, saved, pending_ids)
        };
        if !dropped_ids.is_empty() {
            if let Some(dir) = self
                .paths
                .config_file
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
            {
                for id in dropped_ids {
                    crate::secret_store::delete_trusted_chat_token(dir, &id);
                }
            }
        }
        (result, saved)
    }

    pub fn phase_now(&self) -> Phase {
        *self.phase.lock().expect("phase lock")
    }

    pub fn set_phase(&self, next: Phase) {
        *self.phase.lock().expect("phase lock") = next;
    }

    /// Puts the hidden clock back to now. A failed destroy uses this so the next
    /// attempt waits another full threshold instead of firing on the next tick
    /// (B11).
    pub fn rearm_hidden(&self) {
        *self.hidden_since.lock().expect("hidden lock") = Some(Instant::now());
    }

    /// The last muse.ai URL the webview settled on, kept so a crash rebuild can
    /// go back to the chat the user was reading instead of the home page (N2,
    /// 1.1.4). Every address change on an https muse.ai page is recorded,
    /// in-page chat moves included (P1, P9, 1.1.5). If the shell never
    /// saw one, the list is empty and the rebuild starts at the home page:
    /// WebView2 does not hand its session history to the host, so there is
    /// nothing else to go on, and the README and TESTING say so plainly.
    pub fn record_muse_url(&self, url: &Url) {
        if !is_restorable_muse_url(url) {
            return;
        }
        let uri = url.as_str().to_string();
        let mut urls = LAST_MUSE_URLS.lock().expect("url log lock");
        if urls.last().map(|last| last == &uri).unwrap_or(false) {
            return;
        }
        urls.push(uri);
        let keep = urls.len().saturating_sub(MAX_RECORDED_URLS);
        urls.drain(..keep);
    }

    /// The rebuild target of a crashed window: the newest recorded muse.ai URL,
    /// or `None` when nothing was recorded and the rebuild must use the home
    /// page.
    pub fn last_muse_url() -> Option<String> {
        LAST_MUSE_URLS.lock().expect("url log lock").last().cloned()
    }
    /// Reads `destroy_allowed` under the phase lock, so the read cannot land
    /// between the phase moving to Destroying and the flag being set (B12, M1).
    #[cfg(test)]
    pub fn destroy_in_flight(&self) -> bool {
        let _phase = self.phase.lock().expect("phase lock");
        self.destroy_allowed.load(Ordering::SeqCst)
    }

    /// Atomically clears `destroy_allowed` and marks `destroy_closing` under
    /// the phase lock so a concurrent summon cannot slip between the two flags.
    pub fn take_destroy_allowed_and_mark_closing(&self) -> bool {
        let _phase = self.phase.lock().expect("phase lock");
        if self.destroy_allowed.swap(false, Ordering::SeqCst) {
            self.destroy_closing.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    /// True while a destroy is either authorized or waiting for
    /// `WindowEvent::Destroyed`.
    pub fn destroy_in_progress(&self) -> bool {
        let _phase = self.phase.lock().expect("phase lock");
        self.destroy_allowed.load(Ordering::SeqCst) || self.destroy_closing.load(Ordering::SeqCst)
    }

    /// Clears `destroy_allowed` under the phase lock, for a destroy that failed
    /// to close the window or a summon that took the live window back (B12).
    pub fn clear_destroy_allowed(&self) {
        let _phase = self.phase.lock().expect("phase lock");
        self.destroy_allowed.store(false, Ordering::SeqCst);
    }

    pub fn set_destroy_closing(&self, closing: bool) {
        let _phase = self.phase.lock().expect("phase lock");
        self.destroy_closing.store(closing, Ordering::SeqCst);
    }

    pub fn take_crash_rebuilding(&self) -> bool {
        self.crash_rebuilding.swap(false, Ordering::SeqCst)
    }

    /// Atomically checks under the phase lock whether a destroy is authorized
    /// or still closing until `WindowEvent::Destroyed`. If so, queues
    /// `summon_pending` and returns `true`; otherwise clears `destroy_allowed`
    /// so the caller can safely resume and show the live window.
    pub fn queue_summon_if_destroying(&self) -> bool {
        let _phase = self.phase.lock().expect("phase lock");
        if self.destroy_allowed.load(Ordering::SeqCst)
            || self.destroy_closing.load(Ordering::SeqCst)
        {
            self.summon_pending.store(true, Ordering::SeqCst);
            true
        } else {
            self.destroy_allowed.store(false, Ordering::SeqCst);
            false
        }
    }

    /// Why Destroy now must not run, or `None` when it may. Enable destroy has
    /// to be on, and no destroy may already be closing the window (M1, 1.1.4).
    /// This is the one gate the tray and `windowing::destroy_now` both use.
    pub fn destroy_now_refusal(&self) -> Option<&'static str> {
        if !self.config_snapshot().destroy_enabled {
            return Some("destroy is disabled");
        }
        if self.destroy_in_progress() {
            return Some("a destroy is already closing the window");
        }
        None
    }

    /// Moves the phase to Destroying and raises `destroy_allowed` as one step,
    /// so a summon that reads the phase cannot miss the close that follows
    /// (B12, M1).
    pub fn begin_destroy(&self) {
        let mut phase = self.phase.lock().expect("phase lock");
        self.destroy_allowed.store(true, Ordering::SeqCst);
        *phase = Phase::Destroying;
    }

    /// Runs one event through the state machine and returns the work to do.
    pub fn dispatch(&self, event: Event) -> Vec<Action> {
        let destroy_enabled = self.config_snapshot().destroy_enabled;
        let mut phase = self.phase.lock().expect("phase lock");
        let (next, actions) = decide(*phase, event, destroy_enabled);
        *phase = next;
        // Raised before the lock is released, so a summon that runs between this
        // decision and the window actually closing cannot take the window back
        // and then watch it close underneath the user (B12, M1).
        if actions.contains(&Action::Destroy) {
            self.destroy_allowed.store(true, Ordering::SeqCst);
        }

        let mut hidden_since = self.hidden_since.lock().expect("hidden lock");
        match event {
            Event::Hide => *hidden_since = Some(Instant::now()),
            Event::Summon => *hidden_since = None,
            // Minimized is not hidden, so the clock stays where it is.
            Event::Minimize => {}
            Event::Threshold => {
                if next == Phase::Destroyed || next == Phase::Destroying {
                    *hidden_since = None;
                }
            }
        }

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_a_visible_window_hides_before_it_suspends() {
        let (phase, actions) = decide(Phase::Visible, Event::Hide, false);
        assert_eq!(phase, Phase::HiddenSuspended);
        assert_eq!(actions, vec![Action::HideWindow, Action::Suspend]);
    }

    #[test]
    fn summoning_a_suspended_window_resumes_before_showing() {
        let (phase, actions) = decide(Phase::HiddenSuspended, Event::Summon, false);
        assert_eq!(phase, Phase::Visible);
        assert_eq!(actions, vec![Action::Resume, Action::Show, Action::Focus]);
    }

    #[test]
    fn threshold_destroys_the_webview_when_destroy_is_enabled() {
        let (phase, actions) = decide(Phase::HiddenSuspended, Event::Threshold, true);
        assert_eq!(phase, Phase::Destroying);
        assert_eq!(actions, vec![Action::Destroy]);
    }

    #[test]
    fn threshold_never_destroys_when_destroy_is_disabled() {
        let (phase, actions) = decide(Phase::HiddenSuspended, Event::Threshold, false);
        assert_eq!(phase, Phase::HiddenSuspended);
        assert!(actions.is_empty());
    }

    #[test]
    fn toggling_destroy_off_while_hidden_keeps_the_phase_and_state() {
        // The window is hidden and suspended, then the owner unticks Enable
        // destroy. The next threshold tick must not touch the phase, so the
        // chat, the draft text and the attachment all stay where they were.
        let (phase, actions) = decide(Phase::HiddenSuspended, Event::Threshold, false);
        assert_eq!(phase, Phase::HiddenSuspended);
        assert!(actions.is_empty());
        // Ticking it again resumes the destroy without a fresh Hide.
        let (phase, actions) = decide(phase, Event::Threshold, true);
        assert_eq!(phase, Phase::Destroying);
        assert_eq!(actions, vec![Action::Destroy]);
    }

    #[test]
    fn toggling_destroy_while_destroyed_leaves_the_shell_destroyed() {
        // Unchecked: no automatic destroy can fire from Destroyed either way.
        for enabled in [false, true] {
            let (phase, actions) = decide(Phase::Destroyed, Event::Threshold, enabled);
            assert_eq!(phase, Phase::Destroyed);
            assert!(actions.is_empty());
        }
        // And a summon recreates the window in both modes.
        for enabled in [false, true] {
            let (phase, actions) = decide(Phase::Destroyed, Event::Summon, enabled);
            assert_eq!(phase, Phase::Visible);
            assert_eq!(actions, vec![Action::Recreate]);
        }
    }

    #[test]
    fn summoning_a_destroyed_window_recreates_it() {
        let (phase, actions) = decide(Phase::Destroyed, Event::Summon, false);
        assert_eq!(phase, Phase::Visible);
        assert_eq!(actions, vec![Action::Recreate]);
    }

    #[test]
    fn a_summon_during_the_destroy_is_not_lost() {
        let (phase, actions) = decide(Phase::Destroying, Event::Summon, false);
        assert_eq!(phase, Phase::Visible);
        assert_eq!(actions, vec![Action::Recreate]);
    }

    #[test]
    fn destroying_is_sticky_against_hide_and_threshold() {
        for event in [Event::Hide, Event::Threshold] {
            let (phase, actions) = decide(Phase::Destroying, event, false);
            assert_eq!(phase, Phase::Destroying);
            assert!(actions.is_empty());
        }
    }

    #[test]
    fn threshold_never_fires_while_visible() {
        let (phase, actions) = decide(Phase::Visible, Event::Threshold, false);
        assert_eq!(phase, Phase::Visible);
        assert!(actions.is_empty());
    }

    #[test]
    fn hide_while_already_destroyed_does_nothing() {
        let (phase, actions) = decide(Phase::Destroyed, Event::Hide, false);
        assert_eq!(phase, Phase::Destroyed);
        assert!(actions.is_empty());
    }

    #[test]
    fn minimizing_suspends_the_page_and_keeps_the_taskbar_button() {
        let (phase, actions) = decide(Phase::Visible, Event::Minimize, true);
        assert_eq!(phase, Phase::Minimized);
        assert_eq!(actions, vec![Action::Suspend]);
    }

    #[test]
    fn a_minimized_window_never_triggers_the_threshold() {
        // The clock belongs to hiding, not minimizing, so a window on the
        // taskbar is never destroyed however long it sits there.
        for enabled in [false, true] {
            let (phase, actions) = decide(Phase::Minimized, Event::Threshold, enabled);
            assert_eq!(phase, Phase::Minimized);
            assert!(actions.is_empty());
        }
        let (phase, actions) = decide(Phase::Minimized, Event::Minimize, true);
        assert_eq!(phase, Phase::Minimized);
        assert!(actions.is_empty());
    }

    #[test]
    fn a_minimized_window_resumes_instead_of_reloading() {
        let (phase, actions) = decide(Phase::Minimized, Event::Summon, true);
        assert_eq!(phase, Phase::Visible);
        assert_eq!(actions, vec![Action::Resume, Action::Show, Action::Focus]);
        let (phase, actions) = decide(Phase::Minimized, Event::Hide, true);
        assert_eq!(phase, Phase::HiddenSuspended);
        assert_eq!(actions, vec![Action::HideWindow, Action::Suspend]);
    }

    #[test]
    fn repeated_cycles_always_return_to_the_same_phase() {
        for _ in 0..5 {
            let (phase, _) = decide(Phase::Visible, Event::Hide, false);
            assert_eq!(phase, Phase::HiddenSuspended);
            let (phase, _) = decide(phase, Event::Threshold, true);
            assert_eq!(phase, Phase::Destroying);
            let (phase, _) = decide(phase, Event::Summon, false);
            assert_eq!(phase, Phase::Visible);
        }
    }

    static URL_LOG_LOCK: Mutex<()> = Mutex::new(());

    fn url_log_guard() -> std::sync::MutexGuard<'static, ()> {
        let guard = URL_LOG_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        LAST_MUSE_URLS.lock().expect("url log lock").clear();
        guard
    }

    fn core_for_urls() -> AppCore {
        AppCore {
            paths: Paths {
                profile_gpu_on: PathBuf::new(),
                profile_gpu_off: PathBuf::new(),
                config_file: PathBuf::new(),
            },
            downloads_dir: PathBuf::new(),
            config: Mutex::new(Config::default()),
            phase: Mutex::new(Phase::Visible),
            hidden_since: Mutex::new(None),
            destroy_allowed: AtomicBool::new(false),
            destroy_closing: AtomicBool::new(false),
            crash_rebuilding: AtomicBool::new(false),
            summon_pending: AtomicBool::new(false),
            rebuild_target: Mutex::new(None),
            rebuild_pending: AtomicBool::new(false),
        }
    }

    #[test]
    fn destroy_now_is_refused_while_off_or_while_a_destroy_is_closing() {
        let core = core_for_urls();
        assert_eq!(core.destroy_now_refusal(), Some("destroy is disabled"));
        core.config.lock().expect("config lock").destroy_enabled = true;
        assert_eq!(core.destroy_now_refusal(), None);
        core.begin_destroy();
        assert_eq!(
            core.destroy_now_refusal(),
            Some("a destroy is already closing the window")
        );
        // After CloseRequested atomically flips destroy_allowed -> destroy_closing,
        // a second Destroy now must still be refused until Destroyed clears it.
        assert!(core.take_destroy_allowed_and_mark_closing());
        assert_eq!(
            core.destroy_now_refusal(),
            Some("a destroy is already closing the window")
        );
        core.set_destroy_closing(false);
        assert_eq!(core.destroy_now_refusal(), None);
    }

    #[test]
    fn summon_queues_during_close_requested_to_destroyed_gap() {
        let core = core_for_urls();
        core.begin_destroy();
        assert!(core.take_destroy_allowed_and_mark_closing());
        assert!(!core.destroy_in_flight());
        // Window handle can briefly linger before WindowEvent::Destroyed;
        // summon must queue instead of reviving the dying window.
        assert!(core.queue_summon_if_destroying());
        assert!(core.summon_pending.load(Ordering::SeqCst));
        core.set_destroy_closing(false);
        assert!(!core.queue_summon_if_destroying());
    }

    #[test]
    fn a_completed_muse_page_becomes_the_rebuild_target() {
        let _guard = url_log_guard();
        let core = core_for_urls();
        core.record_muse_url(&Url::parse("https://muse.ai/v/first-video").unwrap());
        assert_eq!(
            AppCore::last_muse_url().as_deref(),
            Some("https://muse.ai/v/first-video")
        );
        core.record_muse_url(&Url::parse("https://muse.ai/v/second-video").unwrap());
        assert_eq!(
            AppCore::last_muse_url().as_deref(),
            Some("https://muse.ai/v/second-video")
        );
    }

    #[test]
    fn an_off_allowlist_page_is_never_the_rebuild_target() {
        let _guard = url_log_guard();
        let core = core_for_urls();
        core.record_muse_url(&Url::parse("https://example.com/watch").unwrap());
        assert_eq!(AppCore::last_muse_url(), None);
        core.record_muse_url(&Url::parse("https://muse.ai/v/kept").unwrap());
        core.record_muse_url(&Url::parse("https://accounts.google.com/signin").unwrap());
        assert_eq!(
            AppCore::last_muse_url().as_deref(),
            Some("https://muse.ai/v/kept")
        );
    }

    #[test]
    fn a_plain_http_muse_page_is_never_recorded_or_restored() {
        // P9: the rebuild only ever opens an https muse.ai page.
        let _guard = url_log_guard();
        let core = core_for_urls();
        let plain = Url::parse("http://muse.ai/v/plain").unwrap();
        assert!(!is_restorable_muse_url(&plain));
        core.record_muse_url(&plain);
        assert_eq!(AppCore::last_muse_url(), None);
        let secure = Url::parse("https://muse.ai/v/secure").unwrap();
        assert!(is_restorable_muse_url(&secure));
        core.record_muse_url(&secure);
        core.record_muse_url(&plain);
        assert_eq!(
            AppCore::last_muse_url().as_deref(),
            Some("https://muse.ai/v/secure")
        );
    }

    #[test]
    fn the_same_page_in_a_row_is_logged_once() {
        let _guard = url_log_guard();
        let core = core_for_urls();
        let page = Url::parse("https://muse.ai/v/reloaded").unwrap();
        for _ in 0..3 {
            core.record_muse_url(&page);
        }
        let recorded = LAST_MUSE_URLS.lock().expect("url log lock").clone();
        assert_eq!(recorded, vec!["https://muse.ai/v/reloaded".to_string()]);
        core.record_muse_url(&Url::parse("https://muse.ai/v/other").unwrap());
        core.record_muse_url(&page);
        assert_eq!(
            AppCore::last_muse_url().as_deref(),
            Some("https://muse.ai/v/reloaded")
        );
    }

    #[test]
    fn only_the_newest_twenty_pages_are_kept() {
        let _guard = url_log_guard();
        let core = core_for_urls();
        for index in 0..MAX_RECORDED_URLS + 5 {
            let url = Url::parse(&format!("https://muse.ai/v/page-{index}")).unwrap();
            core.record_muse_url(&url);
        }
        let recorded = LAST_MUSE_URLS.lock().expect("url log lock").clone();
        assert_eq!(recorded.len(), MAX_RECORDED_URLS);
        assert_eq!(
            recorded.first().map(String::as_str),
            Some("https://muse.ai/v/page-5")
        );
        let newest = format!("https://muse.ai/v/page-{}", MAX_RECORDED_URLS + 4);
        assert_eq!(AppCore::last_muse_url().as_deref(), Some(newest.as_str()));
    }
}
