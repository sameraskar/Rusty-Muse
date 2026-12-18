//! Page zoom.
//!
//! One number in the config drives everything: the tray menu, the Ctrl keys
//! pressed inside the window, and every window built after a destroy. The
//! zoom lives on the WebView2 controller, so a recreated window would come back
//! at 100 percent if the config did not carry it.
//!
//! The Ctrl keys are handled by WebView2's accelerator callback, not by a
//! script in the page: the wrapper still injects exactly one script, the click
//! forwarder. The callback reports the key but not the modifier state, so the
//! Ctrl check reads it from Windows.

use tauri::{AppHandle, Manager};
#[cfg(windows)]
use tauri::WebviewWindow;
#[cfg(windows)]
use webview2_com::AcceleratorKeyPressedEventHandler;
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU};

use crate::config::{DEFAULT_ZOOM_FACTOR, MAX_ZOOM_FACTOR, MIN_ZOOM_FACTOR};
#[cfg(windows)]
use crate::state::WINDOW_LABEL;
use crate::state::AppCore;

/// The steps the tray menu offers and the Ctrl keys walk through, as factors.
pub const STEPS: [f64; 9] = [0.8, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5];

/// Two steps this close are the same step. The config is JSON, so 1.1000000001
/// has to count as 110 percent.
const STEP_MATCH: f64 = 0.005;

const VK_PLUS: u32 = 0xBB;
const VK_MINUS: u32 = 0xBD;
const VK_ZERO: u32 = 0x30;
const VK_NUMPAD_PLUS: u32 = 0x6B;
const VK_NUMPAD_MINUS: u32 = 0x6D;
const VK_NUMPAD_ZERO: u32 = 0x60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCommand {
    In,
    Out,
    Reset,
}

/// Keeps a factor inside the supported range. A value that is not a usable
/// number (NaN from a hand edited file, or zero from a bad division) goes back
/// to the default rather than being clamped to the floor: clamping NaN keeps a
/// NaN.
pub fn clamp_factor(factor: f64) -> f64 {
    if !factor.is_finite() || factor <= 0.0 {
        return DEFAULT_ZOOM_FACTOR;
    }
    factor.clamp(MIN_ZOOM_FACTOR, MAX_ZOOM_FACTOR)
}

/// The factor as the whole percentage the menu shows.
pub fn percent(factor: f64) -> i64 {
    (clamp_factor(factor) * 100.0).round() as i64
}

/// The factor a menu percentage means.
pub fn from_percent(percent: i64) -> f64 {
    clamp_factor(percent as f64 / 100.0)
}

/// The next step up or down. A value that sits between two steps (a hand edited
/// config, or a factor from an older build) moves to its neighbour in that
/// direction. The ends hold: the menu stops at 250 percent going up and 80
/// percent going down, because 50 and 300 exist only for a hand edited file.
pub fn next_step(current: f64, up: bool) -> f64 {
    let current = clamp_factor(current);
    if up {
        STEPS
            .iter()
            .copied()
            .find(|step| *step > current + STEP_MATCH)
            .unwrap_or(STEPS[STEPS.len() - 1])
    } else {
        STEPS
            .iter()
            .copied()
            .rev()
            .find(|step| *step < current - STEP_MATCH)
            .unwrap_or(STEPS[0])
    }
}

/// Whether the tray checkmark belongs on this step.
pub fn is_current(current: f64, step: f64) -> bool {
    percent(current) == percent(step)
}

/// Maps a virtual key plus the modifier state to a zoom command. Anything else
/// is left to the page, which keeps typing, selects and page shortcuts
/// untouched. Alt or AltGr pressed with Ctrl is not a zoom shortcut: on many
/// layouts AltGr arrives as Ctrl plus Alt, and typing a bracket or an @ must
/// never change the zoom (B9).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn key_command(virtual_key: u32, ctrl_down: bool, alt_down: bool) -> Option<KeyCommand> {
    if !ctrl_down || alt_down {
        return None;
    }
    match virtual_key {
        VK_PLUS | VK_NUMPAD_PLUS => Some(KeyCommand::In),
        VK_MINUS | VK_NUMPAD_MINUS => Some(KeyCommand::Out),
        VK_ZERO | VK_NUMPAD_ZERO => Some(KeyCommand::Reset),
        _ => None,
    }
}

/// Applies a factor to the live window and remembers it. Returns the stored
/// factor, so the caller can set the menu checkmark from the same value.
pub fn set(app: &AppHandle, factor: f64, reason: &str) -> f64 {
    let factor = clamp_factor(factor);
    crate::windowing::change_config(app, |config| config.zoom_factor = factor);
    apply(app, factor, reason);
    factor
}

/// Steps one notch. The current value comes from the config, not from WebView2,
/// so the tray and the keys can never drift apart.
pub fn step(app: &AppHandle, up: bool, reason: &str) -> f64 {
    let current = app.state::<AppCore>().config_snapshot().zoom_factor;
    set(app, next_step(current, up), reason)
}

pub fn reset(app: &AppHandle, reason: &str) -> f64 {
    set(app, DEFAULT_ZOOM_FACTOR, reason)
}

/// Puts the remembered factor on the window and keeps the tray checkmark on it.
/// Called on creation, so a window rebuilt after a destroy comes back zoomed.
pub fn apply(app: &AppHandle, factor: f64, reason: &str) {
    let factor = clamp_factor(factor);
    match app.get_webview_window(WINDOW_LABEL) {
        Some(window) => match window.set_zoom(factor) {
            Ok(()) => log::info!("zoom {} percent ({reason})", percent(factor)),
            Err(error) => log::warn!(
                "could not set the zoom to {} percent ({reason}): {error}",
                percent(factor)
            ),
        },
        None => log::debug!(
            "no window to zoom, {} percent kept for the next one ({reason})",
            percent(factor)
        ),
    }
    crate::tray::sync_zoom_checks(app, factor);
}

/// Reads Ctrl from Windows. The accelerator event carries no modifier state.
#[cfg(windows)]
fn ctrl_down() -> bool {
    unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 }
}

/// Reads Alt from Windows. AltGr is reported as Ctrl plus Alt on Windows
/// keyboards, and that pair must never change the zoom (B9).
#[cfg(windows)]
fn alt_down() -> bool {
    unsafe { GetKeyState(VK_MENU.0 as i32) < 0 }
}

/// Installs the Ctrl key handler on the controller. Like the other WebView2
/// hooks this fails soft: a missing callback leaves the tray menu working.
/// Linux attaches a GTK key controller in `platform/linux.rs` instead.
#[cfg(windows)]
pub fn install_keys(window: &WebviewWindow, app: &AppHandle) {
    let handle = app.clone();
    let result = window.with_webview(move |platform| {
        let controller = platform.controller();
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND(0);
            if let Err(error) = unsafe { args.KeyEventKind(&mut kind) } {
                log::warn!("could not read the zoom key event kind: {error}");
                return Ok(());
            }
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                return Ok(());
            }
            let mut key = 0u32;
            if let Err(error) = unsafe { args.VirtualKey(&mut key) } {
                log::warn!("could not read the zoom key: {error}");
                return Ok(());
            }
            let Some(command) = key_command(key, ctrl_down(), alt_down()) else {
                return Ok(());
            };
            if let Err(error) = unsafe { args.SetHandled(true) } {
                log::warn!("could not mark the zoom key handled: {error}");
            }
            match command {
                KeyCommand::In => {
                    step(&handle, true, "Ctrl+=");
                }
                KeyCommand::Out => {
                    step(&handle, false, "Ctrl+-");
                }
                KeyCommand::Reset => {
                    reset(&handle, "Ctrl+0");
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        match unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) } {
            Ok(()) => log::info!("zoom keys installed: Ctrl+=, Ctrl+-, Ctrl+0"),
            Err(error) => log::warn!("zoom keys could not be installed: {error}"),
        }
    });
    if let Err(error) = result {
        log::warn!("could not reach the webview to install the zoom keys: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_are_the_documented_percentages() {
        let percentages: Vec<i64> = STEPS.iter().copied().map(percent).collect();
        assert_eq!(
            percentages,
            vec![80, 100, 110, 125, 150, 175, 200, 225, 250]
        );
        for step in STEPS {
            assert_eq!(clamp_factor(step), step, "step {step} survives the clamp");
        }
    }

    #[test]
    fn stepping_up_walks_the_whole_list_and_holds_at_the_top() {
        let mut factor = STEPS[0];
        let mut seen = vec![percent(factor)];
        for _ in 0..10 {
            factor = next_step(factor, true);
            seen.push(percent(factor));
        }
        assert_eq!(
            seen,
            vec![80, 100, 110, 125, 150, 175, 200, 225, 250, 250, 250]
        );
    }

    #[test]
    fn stepping_down_walks_the_whole_list_and_holds_at_the_bottom() {
        let mut factor = STEPS[STEPS.len() - 1];
        let mut seen = vec![percent(factor)];
        for _ in 0..10 {
            factor = next_step(factor, false);
            seen.push(percent(factor));
        }
        assert_eq!(
            seen,
            vec![250, 225, 200, 175, 150, 125, 110, 100, 80, 80, 80]
        );
    }

    #[test]
    fn a_value_between_steps_moves_to_its_neighbour() {
        assert_eq!(percent(next_step(1.4, true)), 150);
        assert_eq!(percent(next_step(1.4, false)), 125);
        assert_eq!(percent(next_step(0.6, true)), 80);
        assert_eq!(percent(next_step(2.4, true)), 250);
        assert_eq!(percent(next_step(2.4, false)), 225);
        assert_eq!(percent(next_step(2.6, true)), 250, "the top holds");
        assert_eq!(percent(next_step(2.6, false)), 250);
    }

    #[test]
    fn the_floor_and_the_ceiling_are_clamped() {
        assert_eq!(clamp_factor(0.1), MIN_ZOOM_FACTOR);
        assert_eq!(clamp_factor(9.0), MAX_ZOOM_FACTOR);
        assert_eq!(clamp_factor(1.5), 1.5);
        assert_eq!(clamp_factor(f64::NAN), DEFAULT_ZOOM_FACTOR);
        assert_eq!(clamp_factor(f64::INFINITY), DEFAULT_ZOOM_FACTOR);
        assert_eq!(clamp_factor(-1.0), DEFAULT_ZOOM_FACTOR);
        assert_eq!(clamp_factor(0.0), DEFAULT_ZOOM_FACTOR);
    }

    #[test]
    fn a_menu_percentage_round_trips() {
        for step in STEPS {
            assert_eq!(from_percent(percent(step)), step);
            assert!(is_current(step, step));
        }
        assert!(!is_current(1.5, 1.75));
    }

    #[test]
    fn a_hand_edited_factor_that_is_not_a_step_is_never_checked() {
        assert!(!is_current(1.4, 1.5));
        assert!(!is_current(1.4, 1.25));
    }

    #[test]
    fn ctrl_keys_map_to_the_zoom_commands() {
        assert_eq!(key_command(VK_PLUS, true, false), Some(KeyCommand::In));
        assert_eq!(
            key_command(VK_NUMPAD_PLUS, true, false),
            Some(KeyCommand::In)
        );
        assert_eq!(key_command(VK_MINUS, true, false), Some(KeyCommand::Out));
        assert_eq!(
            key_command(VK_NUMPAD_MINUS, true, false),
            Some(KeyCommand::Out)
        );
        assert_eq!(key_command(VK_ZERO, true, false), Some(KeyCommand::Reset));
        assert_eq!(
            key_command(VK_NUMPAD_ZERO, true, false),
            Some(KeyCommand::Reset)
        );
    }

    #[test]
    fn the_same_keys_without_ctrl_reach_the_page() {
        for key in [
            VK_PLUS,
            VK_MINUS,
            VK_ZERO,
            VK_NUMPAD_PLUS,
            VK_NUMPAD_MINUS,
            VK_NUMPAD_ZERO,
        ] {
            assert_eq!(key_command(key, false, false), None, "key {key:#x}");
        }
        assert_eq!(key_command(0x41, true, false), None, "Ctrl+A is not ours");
    }

    #[test]
    fn alt_gr_never_changes_the_zoom() {
        // AltGr arrives as Ctrl plus Alt. Every zoom key with that pair pressed
        // belongs to the page, which is where the typed character goes (B9).
        for key in [
            VK_PLUS,
            VK_MINUS,
            VK_ZERO,
            VK_NUMPAD_PLUS,
            VK_NUMPAD_MINUS,
            VK_NUMPAD_ZERO,
        ] {
            assert_eq!(key_command(key, true, true), None, "key {key:#x}");
        }
    }
}
