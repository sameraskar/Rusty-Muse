//! Counters for Rusty Muse's own sensitive windows and modal dialogs.
//!
//! Options, the update popup and the reconnect popup count as sensitive
//! windows; approval and kill switch dialogs count as modal dialogs. The
//! computer use gate and the screenshot tool read these counters so AI input
//! and capture never reach Rusty Muse's own UI.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use tauri::{Runtime, WebviewWindow, WindowEvent};

/// Open Options, update and reconnect windows.
pub static SENSITIVE_WINDOWS: AtomicUsize = AtomicUsize::new(0);
/// Open approval and kill switch dialogs.
pub static MODAL_DIALOGS: AtomicUsize = AtomicUsize::new(0);

/// Increments a counter while alive and decrements it on drop.
#[derive(Debug)]
pub struct CountGuard {
    counter: &'static AtomicUsize,
}

impl CountGuard {
    fn new(counter: &'static AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        CountGuard { counter }
    }
}

impl Drop for CountGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Held for the lifetime of a sensitive window.
pub fn window_guard() -> CountGuard {
    CountGuard::new(&SENSITIVE_WINDOWS)
}

/// Runs `build` while a sensitive-window guard is already active so a window
/// cannot appear before screenshot blocking begins. Drops the guard if `build`
/// returns `Err`.
pub fn with_pre_acquired_window_guard<T, E, F>(build: F) -> Result<(T, CountGuard), E>
where
    F: FnOnce() -> Result<T, E>,
{
    let guard = window_guard();
    let val = build()?;
    Ok((val, guard))
}

/// Transfers a pre-acquired `CountGuard` onto `window` so it stays active
/// until the window is destroyed.
pub fn attach_guard_until_destroyed<R: Runtime>(window: &WebviewWindow<R>, guard: CountGuard) {
    let guard = Mutex::new(Some(guard));
    window.on_window_event(move |event| {
        if !matches!(event, WindowEvent::Destroyed) {
            return;
        }
        if let Ok(mut slot) = guard.lock() {
            *slot = None;
        }
    });
}

/// Counts `window` as a sensitive window until it is destroyed.
#[cfg_attr(not(test), allow(dead_code))]
pub fn guard_until_destroyed<R: Runtime>(window: &WebviewWindow<R>) {
    attach_guard_until_destroyed(window, window_guard());
}

/// Held for the lifetime of a modal approval or kill switch dialog.
pub fn dialog_guard() -> CountGuard {
    // Wait for any input injection in progress, then count the dialog while
    // still holding the input lock, so every later pre-injection check sees
    // it. The lock is released before the dialog opens. No deadlock: the
    // approval dialog in gate_input opens before inject_guarded takes the
    // lock, never while it is held.
    let _input = crate::computer_use::INPUT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    CountGuard::new(&MODAL_DIALOGS)
}

/// True while any modal dialog is open.
pub fn modal_open() -> bool {
    MODAL_DIALOGS.load(Ordering::SeqCst) > 0
}

/// Number of open Rusty Muse windows a screenshot must not capture: every
/// sensitive window plus every modal dialog, since approval and kill switch
/// dialogs show what the AI asked for.
pub fn sensitive_count() -> usize {
    SENSITIVE_WINDOWS.load(Ordering::SeqCst) + MODAL_DIALOGS.load(Ordering::SeqCst)
}

/// Whether a screenshot may be taken with `sensitive_windows` open.
pub fn screenshot_allowed(sensitive_windows: usize) -> bool {
    sensitive_windows == 0
}

/// Whether a screenshot may be taken right now.
pub fn screenshot_allowed_now() -> bool {
    screenshot_allowed(sensitive_count())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn counts() -> (usize, usize) {
        let windows = SENSITIVE_WINDOWS.load(Ordering::SeqCst);
        let dialogs = MODAL_DIALOGS.load(Ordering::SeqCst);
        (windows, dialogs)
    }

    #[test]
    fn guards_count_up_while_alive_and_down_on_drop() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (windows, dialogs) = counts();
        let window = window_guard();
        let dialog = dialog_guard();
        assert!(!screenshot_allowed_now());
        assert!(modal_open());
        assert_eq!(counts(), (windows + 1, dialogs + 1));
        drop(window);
        drop(dialog);
        assert_eq!(counts(), (windows, dialogs));
    }

    #[test]
    fn pre_acquired_window_guard_blocks_screenshots_during_window_creation_and_releases_on_err() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ((), guard) = with_pre_acquired_window_guard(|| {
            assert!(!screenshot_allowed_now());
            Ok::<_, ()>(())
        })
        .expect("ok build");
        assert!(!screenshot_allowed_now());
        drop(guard);
        assert!(screenshot_allowed_now());

        let err = with_pre_acquired_window_guard(|| {
            assert!(!screenshot_allowed_now());
            Err::<(), _>("boom")
        });
        assert!(err.is_err());
        assert!(screenshot_allowed_now());
    }

    // A-03 regression: no screenshot while a settings, update or approval window is open.
    /// **Validates: Requirements 4.5**
    #[test]
    fn screenshot_refused_while_a_sensitive_window_is_open() {
        assert!(screenshot_allowed(0));
        assert!(!screenshot_allowed(1));
        assert!(!screenshot_allowed(3));
    }
}
