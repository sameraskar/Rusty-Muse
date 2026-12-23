//! Counters for Rusty Muse's own sensitive windows and modal dialogs.
//!
//! Options, the update popup and the reconnect popup count as sensitive
//! windows; approval and kill switch dialogs count as modal dialogs. The
//! computer use gate and the screenshot tool read these counters so AI input
//! and capture never reach Rusty Muse's own UI.

// Some items are only used by tests until the A-03 fix wires them into the
// windows, dialogs and screenshot path.
#![cfg_attr(not(test), allow(dead_code))]

use std::sync::atomic::{AtomicUsize, Ordering};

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

/// Held for the lifetime of a modal approval or kill switch dialog.
pub fn dialog_guard() -> CountGuard {
    CountGuard::new(&MODAL_DIALOGS)
}

/// True while any sensitive window is open.
pub fn sensitive_visible() -> bool {
    SENSITIVE_WINDOWS.load(Ordering::SeqCst) > 0
}

/// True while any modal dialog is open.
pub fn modal_open() -> bool {
    MODAL_DIALOGS.load(Ordering::SeqCst) > 0
}

/// Whether a screenshot may be taken with `sensitive_windows` open.
/// Beta.4 behaviour until the A-03 fix: always allowed.
pub fn screenshot_allowed(sensitive_windows: usize) -> bool {
    let _ = sensitive_windows;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> (usize, usize) {
        let windows = SENSITIVE_WINDOWS.load(Ordering::SeqCst);
        let dialogs = MODAL_DIALOGS.load(Ordering::SeqCst);
        (windows, dialogs)
    }

    #[test]
    fn guards_count_up_while_alive_and_down_on_drop() {
        let (windows, dialogs) = counts();
        let window = window_guard();
        let dialog = dialog_guard();
        assert!(sensitive_visible());
        assert!(modal_open());
        assert_eq!(counts(), (windows + 1, dialogs + 1));
        drop(window);
        drop(dialog);
        assert_eq!(counts(), (windows, dialogs));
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
