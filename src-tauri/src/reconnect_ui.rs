//! Isolated Tunnel Reconnect popup shown once after an update that stopped an
//! active tunnel.
//!
//! Runs as a separate local window (`label = "reconnect"`) with its own minimal
//! capability file (`capabilities/reconnect.json`). Every command checks the
//! window label, `on_navigation` allows only the exact `reconnect.html` URL,
//! and the remote `muse.ai` main window keeps zero API access.
//!
//! The saved marker is cleared as soon as the popup is prepared, so it shows
//! once even if Rusty Muse crashes while it is open. An enabled tunnel
//! restarts automatically before the popup opens (rotating Connector URL and
//! bearer token), and preparing or closing the popup never alters
//! `config.tunnel_enabled` (A16-01).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;

use serde::Serialize;
use tauri::{
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

use crate::config::Config;
use crate::state::AppCore;
use crate::{mcp_server, windowing};

pub const RECONNECT_WINDOW_LABEL: &str = "reconnect";

#[cfg(windows)]
const RECONNECT_PAGE: &str = "http://tauri.localhost/reconnect.html";
#[cfg(target_os = "linux")]
const RECONNECT_PAGE: &str = "tauri://localhost/reconnect.html";

const POPUP_TITLE: &str = "Rusty Muse needs to reconnect";

/// Exact URL-only handoff instruction shown in reconnect UI and Options.
pub const HANDOFF_GUIDANCE: &str =
    "Paste this link into Muse. Token unchanged, do not paste token.";

/// Plain-word pointer to the permanent cloud connection shown on quick reconnect.
pub const CONNECT_ONCE_TIP: &str = "To stop pasting a new link after every restart, open Rusty \
    Options and choose Connect once with the cloud.";

/// Version whose install stopped the tunnel, for `reconnect_get_state`.
static VERSION: Mutex<Option<String>> = Mutex::new(None);
/// True once **Start tunnel now** succeeded. Logged when the popup closes.
static STARTED: AtomicBool = AtomicBool::new(false);
/// True when the user closed the reconnect popup before the tunnel reached
/// Ready during this launch, so Ready sends a quiet notification instead of
/// popping the window back up.
static DISMISSED_EARLY: AtomicBool = AtomicBool::new(false);

pub fn reset_dismissed_early() {
    DISMISSED_EARLY.store(false, Ordering::SeqCst);
}

pub fn was_dismissed_early() -> bool {
    DISMISSED_EARLY.load(Ordering::SeqCst)
}

pub fn is_open(app: &AppHandle) -> bool {
    app.get_webview_window(RECONNECT_WINDOW_LABEL).is_some()
}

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

/// What the popup shows. Only the validated Connector URL is ever sent to this
/// page, and only once the tunnel is ready. The persistent bearer token is
/// never included in the URL handoff.
#[derive(Debug, Clone, Serialize)]
pub struct ReconnectState {
    pub version: String,
    pub phase: String,
    pub detail: String,
    pub connector_url: Option<String>,
    pub auto_copied: bool,
}

/// Decides from the saved reconnect-pending marker whether to show the popup.
#[cfg(test)]
pub fn startup_decision(marker: Option<&str>) -> StartupAction {
    startup_decision_for(marker, true, false)
}

/// Decides whether to show the post-update reconnect popup given both the
/// saved marker and `tunnel_enabled`. A disabled tunnel stays disabled and
/// never opens the reconnect popup even if a stale marker remained (A16-01).
/// `stable_endpoint` is true when a named tunnel gives a fixed Connector URL.
pub fn startup_decision_for(
    marker: Option<&str>,
    tunnel_enabled: bool,
    stable_endpoint: bool,
) -> StartupAction {
    if !tunnel_enabled || stable_endpoint {
        return StartupAction::Normal;
    }
    match marker.map(str::trim).filter(|v| !v.is_empty()) {
        Some(version) => StartupAction::ShowReconnect {
            version: version.to_string(),
        },
        None => StartupAction::Normal,
    }
}

/// The marker value to save after the popup was handled with `answer`. Every
/// answer, closing the window included, clears it so the popup shows once.
pub fn marker_after(answer: ReconnectAnswer, marker: Option<String>) -> Option<String> {
    let _ = (answer, marker);
    None
}

pub fn ensure_reconnect_window(label: &str) -> Result<(), String> {
    if label == RECONNECT_WINDOW_LABEL {
        Ok(())
    } else {
        log::warn!("blocked reconnect popup command from unexpected window label={label}");
        Err("forbidden".to_string())
    }
}

pub fn is_reconnect_url(url: &Url) -> bool {
    url.as_str() == RECONNECT_PAGE
}

/// Maps a button choice from the popup. Anything unknown means **Later**.
pub fn answer_for(choice: &str) -> ReconnectAnswer {
    match choice.trim().to_ascii_lowercase().as_str() {
        "options" => ReconnectAnswer::OpenOptions,
        _ => ReconnectAnswer::Later,
    }
}

/// The explanation shown in the popup and in the native fallback dialog.
pub fn reconnect_message(version: &str) -> String {
    if version.trim().is_empty() {
        format!(
            "Rusty Muse restarted your private quick connection with a new link. \
             {HANDOFF_GUIDANCE} {CONNECT_ONCE_TIP}"
        )
    } else {
        format!(
            "Rusty Muse updated to version {version} and restarted your private quick connection \
             automatically. {HANDOFF_GUIDANCE} {CONNECT_ONCE_TIP}"
        )
    }
}

/// Tunnel phases in which the Connector URL works.
pub fn is_ready_phase(phase: &str) -> bool {
    phase == "ready" || phase == "ready_dns_warning"
}

/// The config change made when the popup is prepared: clears the one-time
/// marker while preserving `cfg.tunnel_enabled` untouched so enabled tunnels
/// survive updates and disabled tunnels stay disabled (A16-01).
pub fn prepare_config(cfg: &mut Config) -> Option<String> {
    cfg.tunnel_reconnect_pending.take()
}

/// The `tunnel_enabled` value preserved when the popup closes. Closing the
/// popup never disables an enabled tunnel and never re-enables one the user
/// stopped in Options or via the Kill Switch (A16-01).
pub fn reconnect_close_enabled(current_setting: bool, _worker_active: bool) -> bool {
    current_setting
}

/// Reads and clears the one-time reconnect marker while preserving
/// `tunnel_enabled`. Runs after `mcp_server::reconcile` so an enabled tunnel
/// is already starting with fresh rotated credentials.
pub fn prepare_startup(app: &AppHandle) -> Option<String> {
    let config = app.state::<AppCore>().config_snapshot();
    let marker = config.tunnel_reconnect_pending;
    marker.as_ref()?;
    windowing::change_config(app, |config| {
        prepare_config(config);
    });
    let stable = matches!(
        crate::tunnel::configured_mode(app),
        crate::tunnel::TunnelMode::Named { .. }
    );
    let StartupAction::ShowReconnect { version } =
        startup_decision_for(marker.as_deref(), config.tunnel_enabled, stable)
    else {
        return None;
    };
    STARTED.store(false, Ordering::SeqCst);
    reset_dismissed_early();
    log::info!("update to {version} restarted the enabled tunnel, showing the reconnect popup");
    Some(version)
}

/// Shows the reconnect popup when an update restarted an enabled tunnel. Call
/// after `mcp_server::reconcile` at startup so the tunnel starts automatically.
pub fn show_on_startup(app: &AppHandle) {
    if let Some(version) = prepare_startup(app) {
        open(app, version);
    }
}

/// Opens or focuses the URL-only reconnect handoff popup when a quick tunnel
/// reaches Ready (after restart, update, or clicking Open connection link).
pub fn open_for_ready(app: &AppHandle) {
    reset_dismissed_early();
    let version = VERSION
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_default();
    open(app, version);
}

/// Clears any remaining marker when the popup closes without altering
/// `config.tunnel_enabled`.
fn finish(app: &AppHandle, answer: ReconnectAnswer) {
    let started = STARTED.load(Ordering::SeqCst);
    let worker_active = crate::tunnel::current_worker_active();
    if !is_ready_phase(&crate::tunnel::snapshot(app).state) {
        DISMISSED_EARLY.store(true, Ordering::SeqCst);
    }
    log::info!(
        "reconnect popup closed: started_from_popup={started} tunnel_running={worker_active}"
    );
    windowing::change_config(app, |config| {
        let marker = config.tunnel_reconnect_pending.take();
        config.tunnel_reconnect_pending = marker_after(answer, marker);
        config.tunnel_enabled = reconnect_close_enabled(config.tunnel_enabled, worker_active);
    });
}

/// Opens the reconnect popup for `version`.
pub fn open(app: &AppHandle, version: String) {
    if let Ok(mut slot) = VERSION.lock() {
        *slot = Some(version.clone());
    }
    if let Some(existing) = app.get_webview_window(RECONNECT_WINDOW_LABEL) {
        let _ = existing.show();
        let _ = existing.set_focus();
        return;
    }

    let built = crate::own_ui::with_pre_acquired_window_guard(|| {
        WebviewWindowBuilder::new(
            app,
            RECONNECT_WINDOW_LABEL,
            WebviewUrl::App("reconnect.html".into()),
        )
        .title(POPUP_TITLE)
        .visible(false)
        .inner_size(560.0, 540.0)
        .min_inner_size(460.0, 440.0)
        .center()
        .on_navigation(|url| {
            if is_reconnect_url(url) {
                true
            } else {
                log::warn!(
                    "blocked navigation from reconnect popup to {}",
                    crate::navigation::origin_label(url)
                );
                false
            }
        })
        .build()
    });

    let (window, guard) = match built {
        Ok(pair) => pair,
        Err(error) => {
            log::warn!("could not open the reconnect popup ({error}), using a native dialog");
            fallback(app, &version);
            return;
        }
    };

    crate::own_ui::attach_guard_until_destroyed(&window, guard);
    crate::icon_anim::set_static_window_icon(&window);
    let handle = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            finish(&handle, ReconnectAnswer::Closed);
        }
    });
    let _ = window.show();
    let _ = window.set_focus();
}

/// Tells the user with a native dialog and leaves the tunnel stopped.
fn fallback(app: &AppHandle, version: &str) {
    finish(app, ReconnectAnswer::Closed);
    let message = reconnect_message(version);
    let spawned = thread::Builder::new()
        .name("muse-reconnect-notice".to_string())
        .spawn(move || crate::dialogs::tell(POPUP_TITLE, &message));
    if let Err(error) = spawned {
        log::warn!("could not show the reconnect notice: {error}");
    }
}

#[tauri::command]
pub fn reconnect_get_state(
    window: WebviewWindow,
    app: AppHandle,
) -> Result<ReconnectState, String> {
    ensure_reconnect_window(window.label())?;
    let version = VERSION
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_default();
    let tunnel = crate::tunnel::snapshot(&app);
    let ready = is_ready_phase(&tunnel.state);
    let connector_url = tunnel
        .connector_url
        .filter(|_| ready)
        .and_then(|url| crate::tunnel::handoff_copy_payload(&url).ok());
    let auto_copied = ready && tunnel.auto_copied;
    Ok(ReconnectState {
        version,
        phase: tunnel.state,
        detail: tunnel.detail,
        connector_url,
        auto_copied,
    })
}

#[tauri::command]
pub fn reconnect_start(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    ensure_reconnect_window(window.label())?;
    mcp_server::reconcile(&app);
    crate::tunnel::enable(&app)?;
    STARTED.store(true, Ordering::SeqCst);
    windowing::change_config(&app, |config| {
        config.tunnel_enabled = true;
        let marker = config.tunnel_reconnect_pending.take();
        config.tunnel_reconnect_pending = marker_after(ReconnectAnswer::StartTunnel, marker);
    });
    log::info!("tunnel started from the reconnect popup");
    crate::options::notify_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn reconnect_respond(
    window: WebviewWindow,
    app: AppHandle,
    choice: String,
) -> Result<(), String> {
    ensure_reconnect_window(window.label())?;
    let answer = answer_for(&choice);
    finish(&app, answer);
    if answer == ReconnectAnswer::OpenOptions {
        crate::options::open(&app);
    }
    if let Some(win) = app.get_webview_window(RECONNECT_WINDOW_LABEL) {
        let _ = win.destroy();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_close_decision_preserves_the_tunnel_setting() {
        // A16-01: closing the reconnect popup must never flip tunnel_enabled.
        for setting in [false, true] {
            for active in [false, true] {
                assert_eq!(
                    reconnect_close_enabled(setting, active),
                    setting,
                    "setting {setting}, worker {active}"
                );
            }
        }
    }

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
    fn preparing_the_popup_clears_the_marker_and_preserves_tunnel_enabled() {
        // A16-01: preparing the reconnect popup clears the one-time marker
        // while keeping tunnel_enabled intact for both enabled and disabled paths.
        let mut config = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        let marker = prepare_config(&mut config);
        assert_eq!(marker.as_deref(), Some("1.2.0-beta.17"));
        assert_eq!(config.tunnel_reconnect_pending, None);
        assert!(config.tunnel_enabled);

        let mut off_cfg = Config {
            tunnel_enabled: false,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        let _ = prepare_config(&mut off_cfg);
        assert_eq!(off_cfg.tunnel_reconnect_pending, None);
        assert!(!off_cfg.tunnel_enabled);
        assert_eq!(
            startup_decision_for(Some("1.2.0-beta.17"), false, false),
            StartupAction::Normal
        );
    }

    // P-07 / A16-01: concrete Config state-transition test across reconnect flows.
    #[test]
    fn the_reconnect_close_decision_preserves_user_intent() {
        // Flow 1: Enabled tunnel auto-restarts across update; closing popup keeps it enabled.
        let mut cfg = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        assert_eq!(prepare_config(&mut cfg).as_deref(), Some("1.2.0-beta.17"));
        assert!(cfg.tunnel_enabled);
        assert_eq!(cfg.tunnel_reconnect_pending, None);
        cfg.tunnel_enabled = reconnect_close_enabled(cfg.tunnel_enabled, true);
        assert!(cfg.tunnel_enabled);

        // Flow 2: Options or Kill Switch disabled the tunnel before close; stays disabled.
        let mut cfg = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        let _ = prepare_config(&mut cfg);
        cfg.tunnel_enabled = false;
        cfg.tunnel_enabled = reconnect_close_enabled(cfg.tunnel_enabled, false);
        assert!(!cfg.tunnel_enabled);

        // Flow 3: Enabled tunnel still starting or retrying when popup closes stays enabled.
        assert!(reconnect_close_enabled(true, false));

        // Flow 4: Marker cleared on prepare so a crash while open never re-shows.
        let mut cfg = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        let _ = prepare_config(&mut cfg);
        assert_eq!(
            startup_decision_for(
                cfg.tunnel_reconnect_pending.as_deref(),
                cfg.tunnel_enabled,
                false,
            ),
            StartupAction::Normal
        );
        assert!(cfg.tunnel_enabled);
    }

    // A named tunnel keeps the same Connector URL across restarts and updates,
    // so the reconnect popup has nothing new to tell the user.
    #[test]
    fn stable_endpoint_skips_the_reconnect_popup() {
        assert_eq!(
            startup_decision_for(Some("1.2.0-beta.18"), true, true),
            StartupAction::Normal
        );
        assert_eq!(
            startup_decision_for(Some("1.2.0-beta.18"), true, false),
            StartupAction::ShowReconnect {
                version: "1.2.0-beta.18".to_string(),
            }
        );
        assert_eq!(
            startup_decision_for(Some("1.2.0-beta.18"), false, true),
            StartupAction::Normal
        );
        assert_eq!(
            startup_decision_for(Some("1.2.0-beta.18"), false, false),
            StartupAction::Normal
        );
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

    #[test]
    fn popup_buttons_map_to_answers_and_unknown_means_later() {
        assert_eq!(answer_for("options"), ReconnectAnswer::OpenOptions);
        assert_eq!(answer_for(" Options "), ReconnectAnswer::OpenOptions);
        assert_eq!(answer_for("later"), ReconnectAnswer::Later);
        assert_eq!(answer_for("start"), ReconnectAnswer::Later);
        assert_eq!(answer_for(""), ReconnectAnswer::Later);
    }

    #[test]
    fn message_names_the_version_and_the_changed_values() {
        let text = reconnect_message("1.2.0-beta.20");
        assert!(text.contains("updated to version 1.2.0-beta.20"));
        assert!(text.contains("restarted your private quick connection automatically"));
        assert!(text.contains(HANDOFF_GUIDANCE));
        assert!(text.contains(CONNECT_ONCE_TIP));
        assert!(!text.contains('\u{2014}'));

        let relaunch = reconnect_message("");
        assert!(relaunch.contains(HANDOFF_GUIDANCE));
        assert!(relaunch.contains(CONNECT_ONCE_TIP));
        assert!(!relaunch.contains('\u{2014}'));
    }

    #[test]
    fn url_and_token_are_only_shown_once_the_tunnel_is_ready() {
        assert!(is_ready_phase("ready"));
        assert!(is_ready_phase("ready_dns_warning"));
        assert!(!is_ready_phase("downloading"));
        assert!(!is_ready_phase("starting"));
        assert!(!is_ready_phase("error"));
        assert!(!is_ready_phase("disabled"));
    }

    // A16-01: enabled tunnel must survive in-app update prepare and popup close,
    // auto-starting before the reconnect popup opens while disabled stays disabled.
    #[test]
    fn tunnel_enabled_survives_update_prepare_and_popup_close() {
        let mut enabled_cfg = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        let marker = prepare_config(&mut enabled_cfg);
        assert_eq!(marker.as_deref(), Some("1.2.0-beta.17"));
        assert_eq!(enabled_cfg.tunnel_reconnect_pending, None);
        assert!(
            enabled_cfg.tunnel_enabled,
            "prepare_config must preserve tunnel_enabled=true across update restart"
        );
        assert!(
            reconnect_close_enabled(true, false),
            "closing the reconnect popup must never turn off an enabled tunnel"
        );

        let mut disabled_cfg = Config {
            tunnel_enabled: false,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        let _ = prepare_config(&mut disabled_cfg);
        assert!(
            !disabled_cfg.tunnel_enabled,
            "disabled tunnel must stay disabled across update restart"
        );
        assert!(!reconnect_close_enabled(false, false));

        let windowing_src = include_str!("windowing.rs");
        let reconcile_pos = windowing_src
            .find("crate::mcp_server::reconcile(app);")
            .expect("windowing setup calls mcp_server::reconcile");
        let reconnect_pos = windowing_src
            .find("crate::reconnect_ui::show_on_startup(app);")
            .expect("windowing setup calls reconnect_ui::show_on_startup");
        assert!(
            reconcile_pos < reconnect_pos,
            "mcp_server::reconcile must run before reconnect_ui::show_on_startup so enabled tunnels auto-start"
        );
    }

    // beta.19: URL handoff popup must be URL-only (no bearer token field or copy)
    // and carry the clear Muse handoff guidance.
    #[test]
    fn reconnect_ui_is_url_only_and_never_exposes_bearer_token() {
        let html = include_str!("../../ui/reconnect.html");
        let js = include_str!("../../ui/reconnect.js");
        let fake_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let state = ReconnectState {
            version: "1.2.0-beta.19".to_string(),
            phase: "ready".to_string(),
            detail: "Tunnel ready.".to_string(),
            connector_url: Some("https://demo.trycloudflare.com/mcp".to_string()),
            auto_copied: false,
        };
        let json = serde_json::to_value(&state).expect("serialize ReconnectState");
        assert!(
            json.get("token").is_none(),
            "ReconnectState must not carry a bearer token field"
        );
        let serialized = serde_json::to_string(&state).expect("serialize JSON string");
        assert!(!serialized.contains(fake_token));
        assert!(
            !html.contains(r#"id="token""#) && !html.contains(r#"id="btn-copy-token""#),
            "reconnect.html must not render or copy the bearer token"
        );
        assert!(
            !js.contains("btn-copy-token") && !js.contains("state.token"),
            "reconnect.js must never read or copy the bearer token"
        );
        assert!(
            html.contains(HANDOFF_GUIDANCE) && js.contains(HANDOFF_GUIDANCE),
            "reconnect UI must show the exact Muse URL-only handoff guidance"
        );
        let redacted = crate::logging::redact(&format!("Authorization: Bearer {fake_token}"));
        assert!(
            !redacted.contains(fake_token),
            "logs must redact any bearer token"
        );
    }

    // Group 3: quick-connection reconnect popup must use plain words (no jargon
    // in visible body copy) and clearly point users to Connect once with the cloud.
    #[test]
    fn reconnect_popup_shows_connect_once_cloud_option_in_plain_words() {
        let html = include_str!("../../ui/reconnect.html");
        assert!(
            html.contains(r#"id="connect-once-tip""#),
            "reconnect.html must include the Connect once cloud callout"
        );
        assert!(
            html.contains("Connect once through our cloud service and stay connected"),
            "reconnect.html must carry the Connect once with the cloud line"
        );
        assert!(
            html.contains("Connect once with the cloud"),
            "reconnect.html must name Connect once with the cloud"
        );
        let body = html
            .split("<body>")
            .nth(1)
            .and_then(|rest| rest.split("</body>").next())
            .expect("reconnect.html body");
        let mut visible = String::with_capacity(body.len());
        let mut in_tag = false;
        for ch in body.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => {
                    in_tag = false;
                    visible.push(' ');
                }
                _ if !in_tag => visible.push(ch),
                _ => {}
            }
        }
        let lower = visible.to_ascii_lowercase();
        for jargon in ["tunnel", "hostname", "endpoint", "provisioning", "bearer"] {
            assert!(
                !lower.contains(jargon),
                "reconnect popup visible body must not contain jargon {jargon:?}"
            );
        }
        let msg = reconnect_message("1.2.0-beta.20");
        assert!(
            msg.contains("Connect once with the cloud"),
            "reconnect_message must mention Connect once with the cloud: {msg}"
        );
        assert!(!msg.contains('\u{2014}'));
    }
}
