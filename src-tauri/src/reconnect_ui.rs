//! Isolated Tunnel Reconnect popup shown once after an update that stopped an
//! active tunnel.
//!
//! Runs as a separate local window (`label = "reconnect"`) with its own minimal
//! capability file. Every command checks the window label, `on_navigation`
//! allows only the exact `reconnect.html` URL, and the remote `muse.ai` main
//! window keeps zero API access.
//!
//! This file currently holds the pure decision helpers as stubs with the beta.4
//! behaviour. Tasks 11.5 to 11.8 implement them and wire in the window and
//! commands.

// Tasks 11.5 to 11.8 wire these items in; until then only tests use them.
#![cfg_attr(not(test), allow(dead_code))]

use tauri::Url;

pub const RECONNECT_WINDOW_LABEL: &str = "reconnect";

#[cfg(windows)]
const RECONNECT_PAGE: &str = "http://tauri.localhost/reconnect.html";
#[cfg(target_os = "linux")]
const RECONNECT_PAGE: &str = "tauri://localhost/reconnect.html";

/// What startup does about the reconnect popup.
#[derive(Debug, PartialEq, Eq)]
pub enum StartupAction {
    Normal,
    ShowReconnect { version: String },
}

/// How the user left the reconnect popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectAnswer {
    StartTunnel,
    OpenOptions,
    Later,
    Closed,
}

/// Decides from the saved reconnect-pending marker whether to show the popup.
pub fn startup_decision(marker: Option<&str>) -> StartupAction {
    let _ = marker;
    StartupAction::Normal
}

/// The marker value to save after the popup was handled with `answer`.
pub fn marker_after(answer: ReconnectAnswer, marker: Option<String>) -> Option<String> {
    let _ = answer;
    marker
}

pub fn ensure_reconnect_window(label: &str) -> Result<(), String> {
    let _ = label;
    Ok(())
}

pub fn is_reconnect_url(url: &Url) -> bool {
    let _ = url;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_popup_shows_once_and_only_with_a_marker() {
        // Feature: beta5-audit-fixes, Property 7: The reconnect popup shows once and only with a marker
        // **Validates: Requirements 6.3, 6.4**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        let answers = [
            ReconnectAnswer::StartTunnel,
            ReconnectAnswer::OpenOptions,
            ReconnectAnswer::Later,
            ReconnectAnswer::Closed,
        ];
        let versions = [
            "1.2.0-beta.5",
            "1.2.0-beta.12",
            "1.2.0",
            "1.2.1",
            "2.0.0-rc.1",
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let marker = if rng.coin() {
                Some(rng.pick(&versions).to_string())
            } else {
                None
            };
            let answer = rng.pick(&answers);
            let decision = startup_decision(marker.as_deref());
            match &marker {
                Some(version) => {
                    let expected = StartupAction::ShowReconnect {
                        version: version.clone(),
                    };
                    assert_eq!(decision, expected);
                }
                None => assert_eq!(decision, StartupAction::Normal),
            }
            assert_eq!(marker_after(answer, marker), None);
        });
    }

    #[test]
    fn reconnect_commands_accept_only_reconnect_window_label() {
        assert!(ensure_reconnect_window(RECONNECT_WINDOW_LABEL).is_ok());
        assert!(ensure_reconnect_window("main").is_err());
        assert!(ensure_reconnect_window("options").is_err());
        assert!(ensure_reconnect_window("update").is_err());
    }

    #[test]
    fn reconnect_navigation_allows_only_exact_reconnect_page() {
        assert!(is_reconnect_url(&Url::parse(RECONNECT_PAGE).unwrap()));
        assert!(!is_reconnect_url(&Url::parse("https://muse.ai").unwrap()));
        assert!(!is_reconnect_url(
            &Url::parse(&format!("{RECONNECT_PAGE}?x=1")).unwrap()
        ));
    }
}
