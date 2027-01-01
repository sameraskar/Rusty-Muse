//! Rusty Options: isolated local settings window.
//!
//! Only this window receives the `options` capability. Every command verifies
//! `window.label() == OPTIONS_WINDOW_LABEL`, the remote `muse.ai` window keeps
//! zero Tauri permissions, no click script is injected here, and external
//! navigations are blocked. Closing the window destroys it completely so
//! tray-destroyed memory stays unaffected.

use serde::Serialize;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_autostart::ManagerExt;

use crate::config::{
    self, ApprovalDefault, ComputerUseLevel, ElevatedPolicy, FileAccessLevel, TrustedChatSession,
    TrustedExpiry, UpdateChannel,
};
use crate::state::AppCore;
use crate::{
    audit, computer_use, dialogs, file_bridge, mcp_server, notify, platform, report, tray, tunnel,
    updater, windowing, zoom,
};

use std::sync::atomic::{AtomicU64, Ordering};

static KILL_DIALOG: KillDialogState = KillDialogState::new();

/// Generation-tagged state for the Kill Switch confirmation dialog.
struct KillDialogState {
    active_gen: AtomicU64,
    bypassed_gen: AtomicU64,
    next_gen: AtomicU64,
}

impl KillDialogState {
    const fn new() -> Self {
        Self {
            active_gen: AtomicU64::new(0),
            bypassed_gen: AtomicU64::new(0),
            next_gen: AtomicU64::new(1),
        }
    }

    fn begin(&self) -> u64 {
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst);
        self.active_gen.store(generation, Ordering::SeqCst);
        generation
    }

    fn try_bypass(&self) -> bool {
        let active = self.active_gen.load(Ordering::SeqCst);
        if active == 0 {
            return false;
        }
        if self
            .active_gen
            .compare_exchange(active, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.bypassed_gen.store(active, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    fn was_bypassed(&self, generation: u64) -> bool {
        generation != 0
            && self
                .bypassed_gen
                .compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
    }

    fn finish(&self, generation: u64) {
        let _ = self
            .active_gen
            .compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum KillSwitchPressAction {
    OpenConfirmDialog,
    EmergencyBypassNow,
}

/// Pure state transition: first press opens confirmation; second press while
/// confirmation is open bypasses it immediately.
#[cfg_attr(not(test), allow(dead_code))]
pub fn kill_switch_action_on_press(dialog_already_open: bool) -> KillSwitchPressAction {
    if dialog_already_open {
        KillSwitchPressAction::EmergencyBypassNow
    } else {
        KillSwitchPressAction::OpenConfirmDialog
    }
}

pub const OPTIONS_WINDOW_LABEL: &str = "options";

#[cfg(windows)]
const OPTIONS_PAGE: &str = "http://tauri.localhost/options.html";
#[cfg(target_os = "linux")]
const OPTIONS_PAGE: &str = "tauri://localhost/options.html";

pub fn is_options_url(url: &Url) -> bool {
    url.as_str() == OPTIONS_PAGE
}

pub fn ensure_options_window(label: &str) -> Result<(), String> {
    if label == OPTIONS_WINDOW_LABEL {
        Ok(())
    } else {
        log::warn!("blocked options command from unexpected window label={label}");
        Err("forbidden".to_string())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct OptionsSnapshot {
    pub version: String,
    pub platform: String,
    pub install_mode: String,
    pub update_channel: UpdateChannel,
    pub update_check_enabled: bool,
    pub destroy_enabled: bool,
    pub hidden_threshold_minutes: u32,
    pub start_with_system: bool,
    pub zoom_factor: f64,
    pub download_complete_dialog: bool,
    pub gpu_acceleration: bool,
    pub linux_safe_mode: bool,
    pub linux_safe_mode_active: bool,
    pub linux_render_summary: Option<String>,
    pub icon_animation_enabled: bool,
    pub reduced_motion_active: bool,
    pub mcp_port: u16,
    pub mcp_running: bool,
    pub mcp_endpoint: String,
    pub mcp_token: Option<String>,
    pub file_access_level: FileAccessLevel,
    pub file_approval_default: ApprovalDefault,
    pub file_show_dotfiles: bool,
    pub file_follow_symlinks: bool,
    pub file_chunked_transfer: bool,
    pub file_max_file_mb: usize,
    pub file_max_chunk_mb: usize,
    pub allowed_folders: Vec<String>,
    pub computer_use_level: ComputerUseLevel,
    pub computer_elevated_policy: ElevatedPolicy,
    pub computer_trusted_expiry: TrustedExpiry,
    pub computer_trusted_expires_at: Option<u64>,
    pub computer_trust_cooldown_until: Option<u64>,
    pub computer_denied_apps: Vec<String>,
    pub trusted_chats: Vec<TrustedChatSession>,
    pub allowed_apps: Vec<String>,
    pub tunnel: tunnel::TunnelSnapshot,
    /// The saved named tunnel hostname, shown in the stable endpoint setup.
    pub stable_endpoint: Option<String>,
    /// True when the active stable endpoint was provisioned via the cloud service.
    pub tunnel_provisioned: bool,
    /// Optional auto-copy of quick-tunnel Connector URL on Ready (default off).
    pub tunnel_auto_copy_url: bool,
}

fn install_mode_label() -> &'static str {
    #[cfg(windows)]
    {
        "Windows NSIS (auto-update supported)"
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("APPIMAGE").is_some() {
            "Linux AppImage (auto-update supported)"
        } else {
            "Linux .deb (manual update notice only)"
        }
    }
}

pub fn snapshot(app: &AppHandle) -> OptionsSnapshot {
    let config = app.state::<AppCore>().config_snapshot();
    let (mcp_running, mcp_token) = mcp_server::status();
    OptionsSnapshot {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        install_mode: install_mode_label().to_string(),
        update_channel: config.effective_update_channel(),
        update_check_enabled: config.update_check_enabled,
        destroy_enabled: config.destroy_enabled,
        hidden_threshold_minutes: config.hidden_threshold_minutes,
        start_with_system: config.start_with_windows,
        zoom_factor: config.zoom_factor,
        download_complete_dialog: config.download_complete_dialog,
        gpu_acceleration: config.gpu_acceleration,
        linux_safe_mode: config.linux_safe_mode,
        #[cfg(target_os = "linux")]
        linux_safe_mode_active: platform::linux_safe_mode_active(),
        #[cfg(not(target_os = "linux"))]
        linux_safe_mode_active: false,
        #[cfg(target_os = "linux")]
        linux_render_summary: Some(platform::linux_render_summary()),
        #[cfg(not(target_os = "linux"))]
        linux_render_summary: None,
        icon_animation_enabled: config.icon_animation_enabled,
        reduced_motion_active: platform::prefers_reduced_motion(),
        mcp_port: config.mcp_port,
        mcp_running,
        mcp_endpoint: format!("http://127.0.0.1:{}/mcp", config.mcp_port),
        mcp_token,
        file_access_level: config.file_access.level,
        file_approval_default: config.file_access.approval_default,
        file_show_dotfiles: config.file_access.show_dotfiles,
        file_follow_symlinks: config.file_access.follow_symlinks,
        file_chunked_transfer: config.file_access.chunked_transfer,
        file_max_file_mb: config.file_access.max_file_bytes / (1024 * 1024),
        file_max_chunk_mb: config.file_access.max_chunk_bytes / (1024 * 1024),
        allowed_folders: config.file_access.allowed_folders,
        computer_use_level: config.computer_use.level,
        computer_elevated_policy: config.computer_use.elevated_policy,
        computer_trusted_expiry: config.computer_use.trusted_expiry,
        computer_trusted_expires_at: config.computer_use.trusted_expires_at,
        computer_trust_cooldown_until: config.computer_use.trust_cooldown_until,
        computer_denied_apps: config.computer_use.denied_apps,
        trusted_chats: config.computer_use.trusted_chats,
        allowed_apps: config.computer_use.allowed_apps,
        tunnel: tunnel::snapshot(app),
        tunnel_provisioned: config.tunnel_provisioned && config.tunnel_hostname.is_some(),
        stable_endpoint: config.tunnel_hostname,
        tunnel_auto_copy_url: config.tunnel_auto_copy_url,
    }
}

pub fn open(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(OPTIONS_WINDOW_LABEL) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    let result = crate::own_ui::with_pre_acquired_window_guard(|| {
        WebviewWindowBuilder::new(
            app,
            OPTIONS_WINDOW_LABEL,
            WebviewUrl::App("options.html".into()),
        )
        .title("Rusty Options")
        .visible(false)
        .inner_size(780.0, 700.0)
        .min_inner_size(620.0, 520.0)
        .on_navigation(|url| {
            if is_options_url(url) {
                true
            } else {
                log::warn!(
                    "blocked navigation from Rusty Options to {}",
                    crate::navigation::origin_label(url)
                );
                false
            }
        })
        .build()
    });
    match result {
        Ok((window, guard)) => {
            crate::own_ui::attach_guard_until_destroyed(&window, guard);
            crate::icon_anim::set_static_window_icon(&window);
            let _ = window.show();
            let _ = window.set_focus();
            log::info!("Rusty Options window opened");
        }
        Err(error) => log::warn!("could not open Rusty Options window: {error}"),
    }
}

pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(OPTIONS_WINDOW_LABEL) {
        let _ = window.destroy();
    }
}

/// Refreshes the Rusty Options UI when a setting changes from the tray or
/// kill switch. Never evaluates script inside the remote `main` window.
pub fn notify_changed(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(OPTIONS_WINDOW_LABEL) {
        let _ = window.eval("if (window.__rustyOptionsRefresh) window.__rustyOptionsRefresh();");
    }
}

/// Requests the Kill Switch with an "Are you sure?" confirmation prompt listing
/// exact effects. Pressing again while the dialog is open bypasses confirmation
/// immediately so a continuing action is stopped at once.
pub fn request_kill_switch(app: &AppHandle, source: &str) {
    if KILL_DIALOG.try_bypass() {
        execute_kill_switch(app, &format!("{source}_emergency_bypass"));
        return;
    }
    let generation = KILL_DIALOG.begin();
    let app_clone = app.clone();
    let src = source.to_string();
    std::thread::spawn(move || {
        let confirmed = dialogs::ask_kill_switch_confirmation();
        let bypassed = KILL_DIALOG.was_bypassed(generation);
        KILL_DIALOG.finish(generation);
        if confirmed && !bypassed {
            execute_kill_switch(&app_clone, &src);
        } else if !bypassed {
            log::info!("kill switch cancelled by user (source={src})");
        }
    });
}

fn format_pids(pids: &[u32]) -> String {
    match pids.len() {
        0 => String::new(),
        1 => format!(" (PID {})", pids[0]),
        _ => {
            let joined = pids
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            format!(" (PIDs {joined})")
        }
    }
}

/// Toast text after the Kill Switch, counting and naming any surviving PIDs.
pub fn kill_switch_toast(report: &computer_use::KillReport) -> String {
    let mut text = String::from("MCP bridge, tunnel and Trusted chat stopped. ");
    text.push_str(&format!("{} AI process tree(s) stopped. ", report.killed));
    if report.elevated_survivors > 0 {
        let pids = format_pids(&report.elevated_pids);
        text.push_str(&format!(
            "{} elevated process(es){pids} ",
            report.elevated_survivors
        ));
        text.push_str("may still be running; close them yourself. ");
    }
    if report.stuck > 0 {
        let pids = format_pids(&report.stuck_pids);
        text.push_str(&format!(
            "{} process(es){pids} did not stop; ",
            report.stuck
        ));
        text.push_str("close them yourself. ");
    }
    text.push_str("30-minute cooldown active.");
    text
}

/// Audit and log summary after the Kill Switch, including surviving PIDs.
pub fn kill_switch_audit_detail(report: &computer_use::KillReport) -> String {
    let elev_pids = format_pids(&report.elevated_pids);
    let stuck_pids = format_pids(&report.stuck_pids);
    format!(
        "stopped bridge+tunnel+trusted, killed {} AI process tree(s), {} elevated may survive{elev_pids}, {} did not stop{stuck_pids}, 30m cooldown",
        report.killed, report.elevated_survivors, report.stuck
    )
}

/// Runs the tunnel stop and config update steps for `execute_kill_switch`.
/// Stops the tunnel before saving `tunnel_enabled = false` so
/// `reconnect_ui::finish` cannot observe a still-active worker (Q-02).
fn run_kill_switch_tunnel_stop_and_config(stop_tunnel: impl FnOnce(), save_config: impl FnOnce()) {
    stop_tunnel();
    save_config();
}

/// Rotates the persisted bridge bearer token after the Kill Switch stopped the
/// server, so a token that may have leaked no longer works. If the new token
/// cannot be stored, the old one is deleted so the next start creates another.
fn revoke_bearer(app: &AppHandle) {
    let Some(dir) = app
        .state::<AppCore>()
        .paths
        .config_file
        .parent()
        .map(std::path::Path::to_path_buf)
    else {
        return;
    };
    if let Err(error) = crate::secret_store::rotate_bearer(&dir) {
        log::warn!("kill switch: {error}");
        crate::secret_store::delete(&dir, crate::secret_store::BEARER_SECRET);
    }
}

/// Executes the Kill Switch immediately: stops bridge, tunnel, and all Trusted
/// chat sessions, stops the processes Rusty Muse started for the AI and the
/// child processes it can still find (elevated ones may survive and are
/// reported), rotates the bridge bearer token, and activates a 30-minute trust
/// cooldown.
pub fn execute_kill_switch(app: &AppHandle, source: &str) {
    computer_use::bump_kill_epoch();
    let cooldown_until = config::now_epoch_secs().saturating_add(config::TRUST_COOLDOWN_SECS);
    let mut report = computer_use::KillReport::default();
    let mut revoked_ids = Vec::new();
    run_kill_switch_tunnel_stop_and_config(
        || {
            report = computer_use::kill_ai_processes();
            tunnel::stop();
            mcp_server::stop();
            revoke_bearer(app);
            tray::sync_tunnel_link_item(app, false);
        },
        || {
            windowing::change_config(app, |cfg| {
                cfg.file_access.level = FileAccessLevel::Off;
                cfg.computer_use.level = ComputerUseLevel::Off;
                cfg.computer_use.trusted_expires_at = None;
                revoked_ids = cfg
                    .computer_use
                    .trusted_chats
                    .drain(..)
                    .map(|s| s.id)
                    .collect();
                cfg.computer_use.trust_cooldown_until = Some(cooldown_until);
                cfg.tunnel_enabled = false;
            });
        },
    );
    if let Some(dir) = tunnel::config_dir(app) {
        for id in revoked_ids {
            crate::secret_store::delete_trusted_chat_token(&dir, &id);
        }
    }
    let detail = kill_switch_audit_detail(&report);
    crate::hotkeys::sync_kill_switch_hotkey(app, false);
    audit::record("bridge", "kill_switch", "killed", source, &detail);
    let cfg = app.state::<AppCore>().config_snapshot();
    tray::sync_all(app, &cfg);
    notify_changed(app);
    notify::toast(
        app,
        "Rusty Muse Kill Switch activated",
        &kill_switch_toast(&report),
    );
    log::warn!("kill switch executed (source={source}): {detail}");
}

/// Entry point kept for callers triggering from Options.
pub fn trigger_kill_switch(app: &AppHandle) {
    request_kill_switch(app, "options");
}

#[tauri::command]
pub fn options_get_state(window: WebviewWindow, app: AppHandle) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_set_setting(
    window: WebviewWindow,
    app: AppHandle,
    key: String,
    value: serde_json::Value,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    match key.as_str() {
        "update_channel" => {
            let channel: UpdateChannel =
                serde_json::from_value(value).map_err(|_| "invalid update channel".to_string())?;
            updater::switch_channel(&app, channel);
        }
        "update_check_enabled" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.update_check_enabled = enabled);
        }
        "destroy_enabled" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.destroy_enabled = enabled);
        }
        "hidden_threshold_minutes" => {
            let minutes = value
                .as_u64()
                .ok_or_else(|| "expected integer minutes".to_string())?
                .clamp(1, 1440) as u32;
            windowing::change_config(&app, |config| config.hidden_threshold_minutes = minutes);
        }
        "start_with_system" => {
            let wanted = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            let result = if wanted {
                app.autolaunch().enable()
            } else {
                app.autolaunch().disable()
            };
            match result {
                Ok(()) => {
                    windowing::change_config(&app, |config| config.start_with_windows = wanted);
                }
                Err(error) => {
                    let actual = app.autolaunch().is_enabled().unwrap_or(false);
                    tray::sync_start_with_windows(&app, actual);
                    return Err(format!("could not update autostart: {error}"));
                }
            }
        }
        "zoom_factor" => {
            let factor = value
                .as_f64()
                .ok_or_else(|| "expected numeric zoom factor".to_string())?;
            zoom::set(&app, factor, "Rusty Options");
        }
        "download_complete_dialog" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.download_complete_dialog = enabled);
        }
        "gpu_acceleration" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.gpu_acceleration = enabled);
        }
        "linux_safe_mode" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.linux_safe_mode = enabled);
        }
        "icon_animation_enabled" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.icon_animation_enabled = enabled);
            crate::icon_anim::set_enabled(&app, enabled);
        }
        "mcp_port" => {
            let port = value
                .as_u64()
                .ok_or_else(|| "expected integer port".to_string())?;
            if !(1024..=65535).contains(&port) {
                return Err("port must be between 1024 and 65535".to_string());
            }
            let current = app.state::<AppCore>().config_snapshot();
            mcp_port_change_allowed(&current, port as u16)?;
            windowing::change_config(&app, |config| config.mcp_port = port as u16);
        }
        "file_access_level" => {
            let level: FileAccessLevel = serde_json::from_value(value)
                .map_err(|_| "invalid file access level".to_string())?;
            windowing::change_config(&app, |config| config.file_access.level = level);
            audit::record(
                "file_access",
                "set_level",
                "allowed",
                &format!("{level:?}"),
                "changed in Rusty Options",
            );
        }
        "file_approval_default" => {
            let mode: ApprovalDefault = serde_json::from_value(value)
                .map_err(|_| "invalid approval default".to_string())?;
            windowing::change_config(&app, |config| config.file_access.approval_default = mode);
            audit::record(
                "file_access",
                "set_approval_default",
                "allowed",
                &format!("{mode:?}"),
                "changed in Rusty Options",
            );
        }
        "file_show_dotfiles" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.file_access.show_dotfiles = enabled);
        }
        "file_follow_symlinks" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.file_access.follow_symlinks = enabled);
        }
        "file_chunked_transfer" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.file_access.chunked_transfer = enabled);
        }
        "file_max_file_mb" => {
            let mb = value
                .as_u64()
                .ok_or_else(|| "expected integer MB".to_string())?
                .clamp(1, 25) as usize;
            windowing::change_config(&app, |config| {
                config.file_access.max_file_bytes = mb * 1024 * 1024;
            });
        }
        "file_max_chunk_mb" => {
            let mb = value
                .as_u64()
                .ok_or_else(|| "expected integer MB".to_string())?
                .clamp(1, 5) as usize;
            windowing::change_config(&app, |config| {
                config.file_access.max_chunk_bytes = mb * 1024 * 1024;
            });
        }
        "computer_use_level" => {
            let level: ComputerUseLevel = serde_json::from_value(value)
                .map_err(|_| "invalid computer use level".to_string())?;
            let mut revoked = 0usize;
            let mut revoked_ids = Vec::new();
            windowing::change_config(&app, |config| {
                let now = config::now_epoch_secs();
                if level != ComputerUseLevel::TrustedChat {
                    revoked_ids = config
                        .computer_use
                        .trusted_chats
                        .iter()
                        .map(|s| s.id.clone())
                        .collect();
                }
                revoked = config::apply_computer_use_level(&mut config.computer_use, level, now);
            });
            if !revoked_ids.is_empty() {
                if let Some(dir) = tunnel::config_dir(&app) {
                    for id in revoked_ids {
                        crate::secret_store::delete_trusted_chat_token(&dir, &id);
                    }
                }
            }
            audit::record(
                "computer_use",
                "set_level",
                "allowed",
                &format!("{level:?}"),
                "changed in Rusty Options",
            );
            if revoked > 0 {
                audit::record(
                    "computer_use",
                    "revoke_trusted_chats",
                    "allowed",
                    &format!("{revoked} token(s)"),
                    "level left Trusted chat",
                );
            }
        }
        "computer_elevated_policy" => {
            let policy: ElevatedPolicy =
                serde_json::from_value(value).map_err(|_| "invalid elevated policy".to_string())?;
            windowing::change_config(&app, |config| config.computer_use.elevated_policy = policy);
            audit::record(
                "computer_use",
                "set_elevated_policy",
                "allowed",
                &format!("{policy:?}"),
                "changed in Rusty Options",
            );
        }
        "computer_trusted_expiry" => {
            let expiry: TrustedExpiry =
                serde_json::from_value(value).map_err(|_| "invalid trusted expiry".to_string())?;
            windowing::change_config(&app, |config| {
                config.computer_use.trusted_expiry = expiry;
                if config.computer_use.level == ComputerUseLevel::TrustedChat {
                    let now = config::now_epoch_secs();
                    config.computer_use.trusted_expires_at =
                        expiry.duration_secs().map(|secs| now.saturating_add(secs));
                }
            });
            audit::record(
                "computer_use",
                "set_trusted_expiry",
                "allowed",
                &format!("{expiry:?}"),
                "changed in Rusty Options",
            );
        }
        "tunnel_auto_copy_url" => {
            let enabled = value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_string())?;
            windowing::change_config(&app, |config| config.tunnel_auto_copy_url = enabled);
            audit::record(
                "tunnel",
                "set_auto_copy_url",
                "allowed",
                if enabled { "enabled" } else { "disabled" },
                "changed in Rusty Options",
            );
        }
        _ => return Err(format!("unknown setting key: {key}")),
    }
    let config = app.state::<AppCore>().config_snapshot();
    mcp_server::reconcile(&app);
    tray::sync_all(&app, &config);
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_run_action(
    window: WebviewWindow,
    app: AppHandle,
    action: String,
) -> Result<String, String> {
    ensure_options_window(window.label())?;
    match action.as_str() {
        "check_updates" => {
            updater::check_from_menu(&app);
            Ok("Update check started.".to_string())
        }
        "open_downloads" => {
            let target = app
                .state::<AppCore>()
                .downloads_dir
                .to_string_lossy()
                .to_string();
            tauri_plugin_opener::OpenerExt::opener(&app)
                .open_path(target, None::<&str>)
                .map_err(|error| format!("could not open Downloads folder: {error}"))?;
            Ok("Opened Downloads folder.".to_string())
        }
        "open_config" => {
            let dir = app
                .state::<AppCore>()
                .paths
                .config_file
                .parent()
                .map(|path| path.to_string_lossy().to_string())
                .ok_or_else(|| "config folder unavailable".to_string())?;
            tauri_plugin_opener::OpenerExt::opener(&app)
                .open_path(dir, None::<&str>)
                .map_err(|error| format!("could not open config folder: {error}"))?;
            Ok("Opened config folder.".to_string())
        }
        "save_log" => {
            report::save_support_log(&app);
            Ok("Support log archive requested.".to_string())
        }
        _ => Err(format!("unknown action: {action}")),
    }
}

#[tauri::command]
pub fn options_pick_folder(
    window: WebviewWindow,
    app: AppHandle,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    let Some(picked) = platform::pick_folder() else {
        return Ok(snapshot(&app));
    };
    let canonical =
        std::fs::canonicalize(&picked).map_err(|e| format!("invalid folder path: {e}"))?;
    let core = app.state::<AppCore>();
    let mut app_dirs = vec![
        core.paths.profile_gpu_on.clone(),
        core.paths.profile_gpu_off.clone(),
        tunnel::tunnel_dir(&app),
    ];
    if let Some(cfg_dir) = core.paths.config_file.parent() {
        app_dirs.push(cfg_dir.to_path_buf());
    }
    if let Some(log_dir) = crate::logging::log_directory() {
        app_dirs.push(log_dir);
    }
    if let Some(reason) = file_bridge::is_denied_grant_path(&canonical, &app_dirs) {
        audit::record(
            "file_access",
            "add_folder",
            "denied",
            &canonical.to_string_lossy(),
            reason,
        );
        return Err(reason.to_string());
    }
    let display = file_bridge::clean_display_path(&canonical);
    windowing::change_config(&app, |config| {
        if !config.file_access.allowed_folders.contains(&display) {
            config.file_access.allowed_folders.push(display.clone());
        }
    });
    audit::record(
        "file_access",
        "add_folder",
        "allowed",
        &display,
        "granted via native folder picker",
    );
    mcp_server::reconcile(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_remove_folder(
    window: WebviewWindow,
    app: AppHandle,
    folder: String,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    windowing::change_config(&app, |config| {
        config
            .file_access
            .allowed_folders
            .retain(|existing| existing != &folder);
    });
    audit::record(
        "file_access",
        "remove_folder",
        "allowed",
        &folder,
        "revoked in Rusty Options",
    );
    mcp_server::reconcile(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_set_allowed_apps(
    window: WebviewWindow,
    app: AppHandle,
    apps: Vec<String>,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    let cleaned: Vec<String> = apps
        .into_iter()
        .map(|entry| entry.trim().to_ascii_lowercase())
        .filter(|entry| !entry.is_empty())
        .collect();
    windowing::change_config(&app, |config| {
        config.computer_use.allowed_apps = cleaned.clone();
    });
    audit::record(
        "computer_use",
        "set_allowed_apps",
        "allowed",
        &format!("{} app(s)", cleaned.len()),
        "allowlist updated",
    );
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_get_audit(
    window: WebviewWindow,
    limit: Option<usize>,
) -> Result<Vec<String>, String> {
    ensure_options_window(window.label())?;
    Ok(audit::read_recent(limit.unwrap_or(100)))
}

#[tauri::command]
pub fn options_kill_switch(
    window: WebviewWindow,
    app: AppHandle,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    trigger_kill_switch(&app);
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_rotate_token(
    window: WebviewWindow,
    app: AppHandle,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    mcp_server::rotate_token(&app)?;
    Ok(snapshot(&app))
}

/// Runs the stop and config-save steps for disabling, cancelling or removing
/// the tunnel. Stops the worker BEFORE saving `tunnel_enabled = false` so
/// `reconnect_ui::finish` cannot observe a still-active worker and write `true`.
fn run_tunnel_disable_steps(stop_worker: impl FnOnce(), save_disabled: impl FnOnce()) {
    stop_worker();
    save_disabled();
}

#[tauri::command]
pub fn options_tunnel_action(
    window: WebviewWindow,
    app: AppHandle,
    action: String,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    match action.as_str() {
        "enable" => {
            // Start first: a refused enable leaves the saved setting as it was.
            // `tunnel::enable` does not read `tunnel_enabled`, so the order is safe.
            tunnel::enable(&app)?;
            windowing::change_config(&app, |config| config.tunnel_enabled = true);
        }
        "disable" => {
            run_tunnel_disable_steps(tunnel::stop, || {
                windowing::change_config(&app, |config| config.tunnel_enabled = false);
            });
            tray::sync_tunnel_link_item(&app, false);
            audit::record(
                "tunnel",
                "disable",
                "allowed",
                "cloudflared",
                "user stopped",
            );
        }
        "cancel" => {
            run_tunnel_disable_steps(
                || tunnel::cancel(&app),
                || {
                    windowing::change_config(&app, |config| config.tunnel_enabled = false);
                },
            );
        }
        "remove" => {
            run_tunnel_disable_steps(tunnel::stop, || {
                windowing::change_config(&app, |config| config.tunnel_enabled = false);
            });
            tunnel::remove_binary(&app)?;
        }
        _ => return Err(format!("unknown tunnel action: {action}")),
    }
    Ok(snapshot(&app))
}

/// One-time setup of the stable named tunnel endpoint. An empty hostname and
/// an empty token clear it. Otherwise both are validated; an empty token keeps
/// the one already stored. The token goes only to the secret store and is
/// never logged, audited or returned. A running tunnel restarts in the new mode.
/// Guard preventing the "Use my own connection" Clear button from silently
/// wiping an active cloud-provisioned endpoint unless explicitly confirmed.
pub fn clear_stable_endpoint_allowed(
    config: &config::Config,
    force_clear_cloud: bool,
) -> Result<(), String> {
    if config.tunnel_provisioned && config.tunnel_hostname.is_some() && !force_clear_cloud {
        return Err(
            "Your permanent cloud connection is active above. Use Private quick connection to switch off the cloud."
                .to_string(),
        );
    }
    Ok(())
}

#[tauri::command]
pub fn options_set_stable_endpoint(
    window: WebviewWindow,
    app: AppHandle,
    hostname: String,
    token: String,
    force_clear_cloud: Option<bool>,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    let Some(dir) = tunnel::config_dir(&app) else {
        return Err("No config folder to store the tunnel token in.".to_string());
    };
    let hostname = hostname.trim();
    let token = token.trim();
    if hostname.is_empty() && token.is_empty() {
        let current = app.state::<AppCore>().config_snapshot();
        clear_stable_endpoint_allowed(&current, force_clear_cloud.unwrap_or(false))?;
        windowing::change_config(&app, |config| {
            config.tunnel_hostname = None;
            config.tunnel_provisioned = false;
        });
        crate::secret_store::delete(&dir, tunnel::TUNNEL_SECRET);
        audit::record(
            "tunnel",
            "clear_stable_endpoint",
            "allowed",
            "cloudflared",
            "stable endpoint removed",
        );
    } else {
        let host = tunnel::validate_hostname(hostname)?;
        if token.is_empty() {
            let stored = crate::secret_store::load(&dir, tunnel::TUNNEL_SECRET);
            let stored = stored.unwrap_or_default();
            if tunnel::validate_tunnel_token(&stored).is_err() {
                return Err("Paste the tunnel token from the Cloudflare dashboard.".to_string());
            }
        } else {
            tunnel::validate_tunnel_token(token)?;
            if let Err(error) = crate::secret_store::save(&dir, tunnel::TUNNEL_SECRET, token) {
                return Err(format!("Could not store the tunnel token: {error}"));
            }
        }
        windowing::change_config(&app, |config| {
            config.tunnel_hostname = Some(host.clone());
            config.tunnel_provisioned = false;
        });
        audit::record(
            "tunnel",
            "set_stable_endpoint",
            "allowed",
            &host,
            "stable endpoint saved",
        );
    }
    if app.state::<AppCore>().config_snapshot().tunnel_enabled {
        tunnel::stop();
        tray::sync_tunnel_link_item(&app, false);
        mcp_server::reconcile(&app);
    }
    Ok(snapshot(&app))
}

/// Provisions a stable per-install cloud endpoint via `provision.inventads.com`
/// using the persistent `install_id` and user-entered beta access code, stores
/// the returned hostname + tunnel token through the existing secret store, and
/// starts the tunnel if a bridge is enabled. Never logs or returns the token.
#[tauri::command]
pub async fn options_provision_cloud_endpoint(
    window: WebviewWindow,
    app: AppHandle,
    invite_code: String,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    let code = invite_code.trim().to_string();
    if code.is_empty() {
        let msg = crate::provision::ProvisionError::WrongAccessCode.user_message();
        return Err(msg.to_string());
    }
    let Some(dir) = tunnel::config_dir(&app) else {
        return Err("No config folder to store the connection settings in.".to_string());
    };

    let mut id_result: Result<String, String> = Err("could not create install_id".to_string());
    windowing::change_config(&app, |config| {
        id_result = crate::provision::ensure_install_id(config);
    });
    let install_id = id_result?;

    let req_id = install_id.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        crate::provision::send_provision_request(&req_id, &code)
    })
    .await
    .map_err(|_| {
        crate::provision::ProvisionError::ProvisionFailed
            .user_message()
            .to_string()
    })?;

    let provisioned = match outcome {
        Ok(endpoint) => endpoint,
        Err(err) => {
            audit::record(
                "tunnel",
                "provision",
                "denied",
                "cloud",
                &format!("{err:?}"),
            );
            return Err(err.user_message().to_string());
        }
    };

    let mut store_result: Result<(), String> = Ok(());
    windowing::change_config(&app, |config| {
        store_result = crate::provision::apply_provisioned_endpoint(&dir, config, &provisioned);
    });
    store_result?;
    audit::record(
        "tunnel",
        "provision",
        "allowed",
        &provisioned.hostname,
        if provisioned.existing {
            "reused existing cloud connection"
        } else {
            "created cloud connection"
        },
    );

    mcp_server::reconcile(&app);
    if mcp_server::status().0 {
        tunnel::stop();
        tray::sync_tunnel_link_item(&app, false);
        tunnel::enable(&app)?;
        windowing::change_config(&app, |config| config.tunnel_enabled = true);
    }
    Ok(snapshot(&app))
}

/// Prevents changing `mcp_port` away from the port mapped by a cloud-provisioned
/// connection (which would otherwise fail remote ingress with HTTP 502).
pub fn mcp_port_change_allowed(config: &config::Config, new_port: u16) -> Result<(), String> {
    if config.tunnel_provisioned && config.tunnel_hostname.is_some() && new_port != config.mcp_port
    {
        return Err(
            "Local port is locked while your permanent cloud connection is active. \
             Switch to Private quick connection or Use my own connection to change the port."
                .to_string(),
        );
    }
    Ok(())
}

/// Decides whether Rusty Options may create a Trusted chat capability token now.
pub fn trusted_chat_creation_allowed(
    cfg: &config::ComputerUseConfig,
    now: u64,
) -> Result<(), String> {
    if cfg.level != ComputerUseLevel::TrustedChat {
        return Err(
            "Switch Computer use to Trusted chat before creating a side-chat token.".to_string(),
        );
    }
    if computer_use::is_trust_cooldown_active(cfg, now) {
        return Err(
            "Kill switch 30-minute trust cooldown is active; wait before creating a Trusted chat."
                .to_string(),
        );
    }
    Ok(())
}

#[tauri::command]
pub fn options_create_trusted_chat(
    window: WebviewWindow,
    app: AppHandle,
    label: String,
    expiry: TrustedExpiry,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    let clean_label = label.trim();
    if clean_label.is_empty() {
        return Err("Enter a label for the trusted chat.".to_string());
    }
    let now = config::now_epoch_secs();
    let cfg = app.state::<AppCore>().config_snapshot();
    trusted_chat_creation_allowed(&cfg.computer_use, now)?;
    let id = mcp_server::random_hex(8)?;
    let token = mcp_server::random_hex(32)?;
    let Some(dir) = tunnel::config_dir(&app) else {
        return Err("No config folder to store the side-chat token in.".to_string());
    };
    crate::secret_store::save_trusted_chat_token(&dir, &id, &token)
        .map_err(|e| format!("Could not store side-chat token securely: {e}"))?;
    let expires_at_epoch = expiry.duration_secs().map(|secs| now.saturating_add(secs));
    let session = TrustedChatSession {
        id,
        label: clean_label.to_string(),
        token,
        expiry,
        created_at_epoch: now,
        expires_at_epoch,
    };
    windowing::change_config(&app, |config| {
        config.computer_use.trusted_chats.push(session);
    });
    audit::record(
        "computer_use",
        "create_trusted_chat",
        "allowed",
        clean_label,
        &format!("expiry={expiry:?}"),
    );
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_revoke_trusted_chat(
    window: WebviewWindow,
    app: AppHandle,
    id: String,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    windowing::change_config(&app, |config| {
        config.computer_use.trusted_chats.retain(|s| s.id != id);
    });
    if let Some(dir) = tunnel::config_dir(&app) {
        crate::secret_store::delete_trusted_chat_token(&dir, &id);
    }
    audit::record(
        "computer_use",
        "revoke_trusted_chat",
        "allowed",
        &id,
        "revoked in Rusty Options",
    );
    Ok(snapshot(&app))
}

#[tauri::command]
pub fn options_set_denied_apps(
    window: WebviewWindow,
    app: AppHandle,
    apps: Vec<String>,
) -> Result<OptionsSnapshot, String> {
    ensure_options_window(window.label())?;
    let cleaned: Vec<String> = apps
        .into_iter()
        .map(|entry| entry.trim().to_ascii_lowercase())
        .filter(|entry| !entry.is_empty())
        .collect();
    windowing::change_config(&app, |config| {
        config.computer_use.denied_apps = cleaned.clone();
    });
    audit::record(
        "computer_use",
        "set_denied_apps",
        "allowed",
        &format!("{} app(s)", cleaned.len()),
        "user denylist updated",
    );
    Ok(snapshot(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_commands_accept_only_options_window_label() {
        assert!(ensure_options_window(OPTIONS_WINDOW_LABEL).is_ok());
        assert!(ensure_options_window("main").is_err());
        assert!(ensure_options_window("other").is_err());
    }

    #[test]
    fn options_navigation_allows_only_exact_options_page() {
        assert!(is_options_url(&Url::parse(OPTIONS_PAGE).unwrap()));
        assert!(!is_options_url(&Url::parse("https://muse.ai").unwrap()));
        assert!(!is_options_url(
            &Url::parse(&format!("{OPTIONS_PAGE}?foo=bar")).unwrap()
        ));
    }

    #[test]
    fn kill_switch_second_press_bypasses_confirmation() {
        assert_eq!(
            kill_switch_action_on_press(false),
            KillSwitchPressAction::OpenConfirmDialog
        );
        assert_eq!(
            kill_switch_action_on_press(true),
            KillSwitchPressAction::EmergencyBypassNow
        );
    }

    // A-05: the toast must not claim success when elevated processes survive.
    /// **Validates: Requirements 7.3, 7.6**
    #[test]
    fn kill_switch_toast_reports_elevated_survivors() {
        let clean = kill_switch_toast(&computer_use::KillReport {
            killed: 2,
            ..Default::default()
        });
        assert!(clean.contains("2 AI process tree(s) stopped"));
        assert!(!clean.contains("elevated"));
        assert!(!clean.contains("did not stop"));
        let stuck = kill_switch_toast(&computer_use::KillReport {
            stuck: 2,
            ..Default::default()
        });
        assert!(stuck.contains("2 process(es) did not stop; close them yourself"));
        let partial = kill_switch_toast(&computer_use::KillReport {
            killed: 1,
            elevated_survivors: 3,
            ..Default::default()
        });
        assert!(partial.contains("1 AI process tree(s) stopped"));
        assert!(
            partial.contains("3 elevated process(es) may still be running; close them yourself")
        );
    }

    // P-02 regression: toast and audit detail must name surviving PIDs.
    #[test]
    fn kill_switch_toast_and_audit_name_surviving_pids() {
        let report = computer_use::KillReport {
            killed: 1,
            elevated_survivors: 1,
            stuck: 2,
            elevated_pids: vec![4242],
            stuck_pids: vec![5151, 6262],
        };
        let toast = kill_switch_toast(&report);
        assert!(toast.contains("4242"), "toast={toast}");
        assert!(toast.contains("5151"), "toast={toast}");
        assert!(toast.contains("6262"), "toast={toast}");
        let audit = kill_switch_audit_detail(&report);
        assert!(audit.contains("4242"), "audit={audit}");
        assert!(audit.contains("5151"), "audit={audit}");
        assert!(audit.contains("6262"), "audit={audit}");
    }

    // N-09: the Options page must carry the same kill switch and expiry promises
    // as the dialog, not the beta.4 wording.
    /// **Validates: Requirements 7.1, 7.2**
    #[test]
    fn options_page_kill_switch_and_expiry_text_match_the_effects() {
        let html = include_str!("../../ui/options.html");
        assert!(!html.contains("untouched"));
        assert!(html.contains("child processes it can still find"));
        let start = html
            .find("id=\"computer-trusted-expiry\"")
            .expect("expiry select");
        let select = &html[start..];
        let end = select.find("</select>").expect("select end");
        let forever = select[..end]
            .lines()
            .find(|line| line.contains("value=\"forever\""))
            .expect("forever option");
        assert!(forever.contains("leaving Trusted chat"), "{forever}");
    }

    // N-10: a capability token can only be created at the Trusted chat level.
    /// **Validates: Requirements 7.4**
    #[test]
    fn trusted_chat_tokens_are_created_only_at_trusted_chat() {
        let ask = config::ComputerUseConfig {
            level: ComputerUseLevel::AskEveryAction,
            ..config::ComputerUseConfig::default()
        };
        let refused = trusted_chat_creation_allowed(&ask, 1000).unwrap_err();
        assert!(refused.contains("Trusted chat"), "{refused}");
        let trusted = config::ComputerUseConfig {
            level: ComputerUseLevel::TrustedChat,
            ..config::ComputerUseConfig::default()
        };
        assert_eq!(trusted_chat_creation_allowed(&trusted, 1000), Ok(()));
        let cool = config::ComputerUseConfig {
            trust_cooldown_until: Some(2000),
            ..trusted
        };
        let blocked = trusted_chat_creation_allowed(&cool, 1000).unwrap_err();
        assert!(blocked.contains("cooldown"), "{blocked}");
    }

    // P-05 regression: stopping the worker must happen before saving
    // tunnel_enabled=false so reconnect_ui::finish cannot race and write true.
    #[test]
    fn tunnel_disable_stops_worker_before_saving_disabled() {
        let worker_active = std::sync::atomic::AtomicBool::new(true);
        let saved_enabled = std::sync::atomic::AtomicBool::new(true);
        run_tunnel_disable_steps(
            || {
                worker_active.store(false, std::sync::atomic::Ordering::SeqCst);
            },
            || {
                let active = worker_active.load(std::sync::atomic::Ordering::SeqCst);
                assert!(
                    !active,
                    "worker must stop before saving tunnel_enabled=false"
                );
                let close_val = crate::reconnect_ui::reconnect_close_enabled(false, active);
                assert!(!close_val);
                saved_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
            },
        );
        assert!(!saved_enabled.load(std::sync::atomic::Ordering::SeqCst));
    }

    // Q-02 regression: execute_kill_switch must stop the tunnel before saving
    // tunnel_enabled=false so reconnect_ui::finish cannot race and write true.
    #[test]
    fn kill_switch_stops_tunnel_before_saving_config() {
        let worker_active = std::sync::atomic::AtomicBool::new(true);
        let saved_enabled = std::sync::atomic::AtomicBool::new(true);
        run_kill_switch_tunnel_stop_and_config(
            || {
                worker_active.store(false, std::sync::atomic::Ordering::SeqCst);
            },
            || {
                let active = worker_active.load(std::sync::atomic::Ordering::SeqCst);
                assert!(
                    !active,
                    "kill switch must stop tunnel before saving tunnel_enabled=false"
                );
                assert!(!crate::reconnect_ui::reconnect_close_enabled(false, active));
                saved_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
            },
        );
        assert!(!saved_enabled.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn kill_switch_dialog_generation_prevents_stale_close_and_repeat_bypass() {
        let state = KillDialogState::new();
        let g1 = state.begin();
        assert!(state.try_bypass(), "first bypass while g1 is open succeeds");
        assert!(
            !state.try_bypass(),
            "repeat press after bypass must not bypass a closed dialog"
        );
        let g2 = state.begin();
        assert_ne!(g1, g2, "each dialog must receive a distinct generation");
        state.finish(g1);
        assert!(
            state.try_bypass(),
            "stale finish(g1) must not clear active g2"
        );
        assert!(state.was_bypassed(g2));
        state.finish(g2);
    }

    #[test]
    fn docs_match_tray_menu_and_side_chat_token_behaviour() {
        let readme = include_str!("../../README.md");
        let testing_linux = include_str!("../../TESTING-LINUX.md");
        let dialogs_src = include_str!("dialogs.rs");

        assert!(
            !readme.contains("treated like any other request and asks again"),
            "README must not claim side-chat tokens ask again outside trusted_chat"
        );
        assert!(
            !readme.contains("On `1.2.0-beta.3`"),
            "README must not keep stale 1.2.0-beta.3 wording"
        );
        let readme_tray = readme
            .split("## Tray menu")
            .nth(1)
            .and_then(|rest| rest.split("\n## ").next())
            .expect("README tray section");
        assert!(readme_tray.contains("Rusty Options"));
        assert!(readme_tray.contains("Kill Switch"));

        let linux_tray = testing_linux
            .split("### 3. Tray and close to tray")
            .nth(1)
            .and_then(|rest| rest.split("\n### ").next())
            .expect("TESTING-LINUX tray section");
        assert!(linux_tray.contains("Rusty Options"));
        assert!(linux_tray.contains("Kill Switch"));

        assert!(
            !dialogs_src.contains("updater is not wired for Linux yet"),
            "dialogs.rs doc comment must reflect Linux updater wiring"
        );
    }

    #[test]
    fn mcp_port_is_locked_while_cloud_connection_is_provisioned() {
        let mut cfg = config::Config::default();
        assert!(mcp_port_change_allowed(&cfg, 40000).is_ok());

        cfg.tunnel_provisioned = true;
        cfg.tunnel_hostname = Some("u-abc123.inventads.com".to_string());
        assert!(mcp_port_change_allowed(&cfg, cfg.mcp_port).is_ok());
        let err = mcp_port_change_allowed(&cfg, 40000)
            .expect_err("changing mcp_port while cloud provisioned must fail");
        assert!(err.contains("locked"));

        cfg.tunnel_provisioned = false;
        assert!(mcp_port_change_allowed(&cfg, 40000).is_ok());
    }

    #[test]
    fn clear_own_endpoint_cannot_silently_wipe_cloud_connection() {
        let mut cfg = config::Config::default();
        assert!(clear_stable_endpoint_allowed(&cfg, false).is_ok());
        cfg.tunnel_provisioned = true;
        cfg.tunnel_hostname = Some("u-abc123.inventads.com".to_string());
        assert!(clear_stable_endpoint_allowed(&cfg, false).is_err());
        assert!(clear_stable_endpoint_allowed(&cfg, true).is_ok());
    }

    #[test]
    fn options_ui_a11y_bauhaus_theme_and_plain_words() {
        let html = include_str!("../../ui/options.html");
        let js = include_str!("../../ui/options.js");
        let rec_html = include_str!("../../ui/reconnect.html");
        let rec_js = include_str!("../../ui/reconnect.js");
        let upd_html = include_str!("../../ui/update.html");
        let off_html = include_str!("../../ui/offline.html");
        for (name, doc) in [
            ("options.html", html),
            ("reconnect.html", rec_html),
            ("update.html", upd_html),
            ("offline.html", off_html),
        ] {
            assert!(doc.contains("<main"), "{name} must have a <main> landmark");
            assert!(
                doc.contains(":focus-visible"),
                "{name} must style :focus-visible"
            );
            assert!(
                doc.contains("prefers-color-scheme: light"),
                "{name} must include light theme"
            );
            assert!(
                doc.contains("#b53f16") && !doc.contains("#3b82f6"),
                "{name} must use Bauhaus copper accent instead of generic blue"
            );
        }
        assert!(html.contains("prefers-reduced-motion: reduce"));
        assert!(html.contains(r#"aria-label="Side chat name""#));
        assert!(html.contains(r#"aria-label="Side chat expiry""#));
        assert!(!html.contains("Mira") && !rec_html.contains("Mira") && !rec_js.contains("Mira"));
        assert!(js.contains(r#"tunnel.state !== "disabled""#));
        assert!(js.contains("clearBtn.disabled = !isOwnStable"));
        assert!(js.contains("if (fieldId) clearDirty(fieldId);"));
    }

    #[test]
    fn tunnel_error_state_offers_direct_retry_in_options_ui() {
        let options_js = include_str!("../../ui/options.js");
        assert!(
            options_js.contains(r#"tunnel.state !== "error""#),
            "renderTunnel must treat error state as inactive so Enable tunnel retries directly"
        );
    }

    fn check_docs_for_version(ver: &str, readme: &str, testing_linux: &str) -> Result<(), String> {
        if !ver.contains("-beta.") {
            let expected_exe = format!("Muse_{ver}_x64-setup.exe");
            let expected_deb = format!("Muse_{ver}_amd64.deb");
            let expected_appimage = format!("Muse_{ver}_amd64.AppImage");
            let wrong_beta = format!("The current beta version is `{ver}`");
            if !readme.contains(&expected_exe) {
                return Err(format!("README must list {expected_exe}"));
            }
            if !readme.contains(&expected_deb) || !readme.contains(&expected_appimage) {
                return Err(format!(
                    "README must list {expected_deb} and {expected_appimage}"
                ));
            }
            if readme.contains(&wrong_beta) {
                return Err(format!(
                    "README must not claim stable {ver} is a beta version"
                ));
            }
            return Ok(());
        }

        let expected_beta = format!("The current beta version is `{ver}`");
        let expected_deb = format!("Rusty-Muse-{ver}-Linux-x64.deb");
        let expected_appimage = format!("Rusty-Muse-{ver}-Linux-x64.AppImage");
        let expected_path = format!("Version path: `{ver}`");
        if !readme.contains(&expected_beta) {
            return Err(format!("README must list current version {ver}"));
        }
        if !readme.contains(&expected_deb) || !readme.contains(&expected_appimage) {
            return Err(format!("README Linux install commands must match {ver}"));
        }
        if !readme.contains(&expected_path) {
            return Err(format!("README version path must start at {ver}"));
        }

        let linux_install = testing_linux
            .split("### 13.")
            .next()
            .ok_or_else(|| "TESTING-LINUX install section".to_string())?;
        let linux_wayland = testing_linux
            .split("## If the window is blank white on Wayland")
            .nth(1)
            .ok_or_else(|| "TESTING-LINUX Wayland section".to_string())?;
        if !linux_install.contains(&expected_deb) || !linux_install.contains(&expected_appimage) {
            return Err(format!("TESTING-LINUX install section must match {ver}"));
        }
        if !linux_wayland.contains(&expected_appimage) {
            return Err(format!(
                "TESTING-LINUX Wayland troubleshooting must match {ver}"
            ));
        }
        Ok(())
    }

    #[test]
    fn docs_and_comments_match_current_beta_version() {
        let ver = env!("CARGO_PKG_VERSION");
        let readme = include_str!("../../README.md");
        let testing_linux = include_str!("../../TESTING-LINUX.md");
        let mcp_src = include_str!("mcp_server.rs");

        if let Err(msg) = check_docs_for_version(ver, readme, testing_linux) {
            panic!("{msg}");
        }
        assert!(
            testing_linux.contains("beta.10 checks (section 18)"),
            "TESTING-LINUX Results table must include beta.10 checks (section 18)"
        );
        assert!(
            testing_linux.contains("beta.11 checks (section 19)"),
            "TESTING-LINUX Results table must include beta.11 checks (section 19)"
        );
        assert!(
            testing_linux.contains("beta.12 checks (section 20)"),
            "TESTING-LINUX Results table must include beta.12 checks (section 20)"
        );
        assert!(
            testing_linux.contains("beta.13 checks (section 21)"),
            "TESTING-LINUX Results table must include beta.13 checks (section 21)"
        );
        assert!(
            testing_linux.contains("beta.14 checks (section 22)"),
            "TESTING-LINUX Results table must include beta.14 checks (section 22)"
        );
        assert!(
            testing_linux.contains("beta.15 checks (section 23)"),
            "TESTING-LINUX Results table must include beta.15 checks (section 23)"
        );
        assert!(
            testing_linux.contains("beta.16 checks (section 24)"),
            "TESTING-LINUX Results table must include beta.16 checks (section 24)"
        );
        assert!(
            testing_linux.contains("beta.17 checks (section 25)"),
            "TESTING-LINUX Results table must include beta.17 checks (section 25)"
        );
        assert!(
            testing_linux.contains("beta.18 checks (section 26)"),
            "TESTING-LINUX Results table must include beta.18 checks (section 26)"
        );
        assert!(
            testing_linux.contains("beta.19 checks (section 27)"),
            "TESTING-LINUX Results table must include beta.19 checks (section 27)"
        );
        assert!(
            testing_linux.contains("beta.20 checks (section 28)"),
            "TESTING-LINUX Results table must include beta.20 checks (section 28)"
        );
        assert!(
            testing_linux.contains("beta.21 checks (section 29)"),
            "TESTING-LINUX Results table must include beta.21 checks (section 29)"
        );
        assert!(
            testing_linux.contains("beta.22 checks (section 30)"),
            "TESTING-LINUX Results table must include beta.22 checks (section 30)"
        );
        assert!(
            !mcp_src.contains("The token still authorizes the file tools at any level"),
            "mcp_server.rs must not keep stale side-chat token comment"
        );
    }

    #[test]
    fn docs_version_check_accepts_stable_release_version() {
        let stable_readme = concat!(
            "Download `Muse_1.2.0_x64-setup.exe` for Windows, ",
            "`Muse_1.2.0_amd64.deb` or `Muse_1.2.0_amd64.AppImage` for Linux."
        );
        assert!(
            check_docs_for_version("1.2.0", stable_readme, "").is_ok(),
            "stable 1.2.0 docs must pass without beta-only strings"
        );
        assert!(
            check_docs_for_version("1.2.0", "stale Muse_1.1.6_x64-setup.exe", "").is_err(),
            "stable docs missing current version installers must fail"
        );
    }

    #[test]
    fn rusty_muse_icon_set_uses_new_orange_r_artwork_and_full_sizes() {
        fn read_png_ihdr(path: &std::path::Path) -> (u32, u32, u8) {
            let bytes = std::fs::read(path)
                .unwrap_or_else(|e| panic!("missing icon {}: {e}", path.display()));
            assert!(
                bytes.len() >= 26
                    && &bytes[..8] == b"\x89PNG\r\n\x1a\n"
                    && &bytes[12..16] == b"IHDR",
                "invalid PNG header in {}",
                path.display()
            );
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            let color_type = bytes[25];
            (width, height, color_type)
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source_path = root.join("icon-source.png");
        let source_bytes = std::fs::read(&source_path).expect("read src-tauri/icon-source.png");
        assert_eq!(
            read_png_ihdr(&source_path),
            (1024, 1024, 6),
            "icon-source.png must be a 1024x1024 RGBA PNG"
        );
        assert_ne!(
            source_bytes.len(),
            16_295,
            "icon-source.png must be updated from the old white-M placeholder"
        );
        assert_ne!(
            source_bytes.len(),
            369_487,
            "icon-source.png must be updated from Concept C to transparent Design 2"
        );
        assert_ne!(
            source_bytes.len(),
            60_397,
            "icon-source.png must be updated from black-background Design 2 to transparent Design 2"
        );
        assert!(
            !root.join("icon-source.svg").exists(),
            "obsolete white-M icon-source.svg must be removed"
        );

        let icons_dir = root.join("icons");
        for (file, expected) in [
            ("16x16.png", (16, 16, 6)),
            ("32x32.png", (32, 32, 6)),
            ("64x64.png", (64, 64, 6)),
            ("128x128.png", (128, 128, 6)),
            ("128x128@2x.png", (256, 256, 6)),
            ("icon.png", (512, 512, 6)),
        ] {
            assert_eq!(
                read_png_ihdr(&icons_dir.join(file)),
                expected,
                "unexpected dimensions or color type for icons/{file}"
            );
        }
        for svg_name in ["rm-design1.svg", "rm-design2.svg"] {
            let svg = std::fs::read_to_string(icons_dir.join(svg_name))
                .unwrap_or_else(|e| panic!("missing vector {svg_name}: {e}"));
            assert!(
                svg.contains("<svg") && svg.contains("<circle") && svg.contains("<path"),
                "vector {svg_name} must contain clean SVG paths"
            );
            assert!(
                !svg.contains("<rect"),
                "vector {svg_name} must have a transparent background without a rect box"
            );
        }
        let anim_dir = icons_dir.join("anim");
        for size in [16u32, 32, 48] {
            for frame in 0u8..=40 {
                let path = anim_dir.join(format!("{size}/frame-{frame:02}.png"));
                assert_eq!(
                    read_png_ihdr(&path),
                    (size, size, 6),
                    "unexpected dimensions for {}",
                    path.display()
                );
            }
        }
        let pack = std::fs::read(anim_dir.join("frames.bin")).expect("read anim/frames.bin");
        assert_eq!(&pack[..4], b"RMIA", "invalid anim/frames.bin magic");
        assert_eq!((pack[4], pack[5], pack[6]), (1, 41, 3));

        let ico = std::fs::read(icons_dir.join("icon.ico")).expect("read icons/icon.ico");
        assert!(
            ico.len() >= 6
                && u16::from_le_bytes([ico[0], ico[1]]) == 0
                && u16::from_le_bytes([ico[2], ico[3]]) == 1,
            "invalid ICO header in icons/icon.ico"
        );
        let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
        assert!(
            ico.len() >= 6 + count * 16,
            "truncated ICO directory in icons/icon.ico"
        );
        let mut ico_sizes = Vec::with_capacity(count);
        for i in 0..count {
            let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
            let w = if entry[0] == 0 {
                256u32
            } else {
                u32::from(entry[0])
            };
            let h = if entry[1] == 0 {
                256u32
            } else {
                u32::from(entry[1])
            };
            assert_eq!(w, h, "ICO entry {i} must be square");
            ico_sizes.push(w);
        }
        for required in [16u32, 24, 32, 48, 64, 256] {
            assert!(
                ico_sizes.contains(&required),
                "icons/icon.ico missing {required}x{required} frame (found {ico_sizes:?})"
            );
        }

        let win_raw = include_str!("../tauri.conf.json");
        let win_conf: serde_json::Value =
            serde_json::from_str(win_raw).expect("parse tauri.conf.json");
        let win_icons: Vec<&str> = win_conf["bundle"]["icon"]
            .as_array()
            .expect("tauri.conf.json bundle.icon array")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(
            win_icons.first().copied(),
            Some("icons/32x32.png"),
            "tauri.conf.json must keep icons/32x32.png first for default_window_icon"
        );
        for req in [
            "icons/16x16.png",
            "icons/32x32.png",
            "icons/64x64.png",
            "icons/128x128.png",
            "icons/128x128@2x.png",
            "icons/icon.ico",
        ] {
            assert!(
                win_icons.contains(&req),
                "tauri.conf.json missing {req} in bundle.icon"
            );
        }
        assert_eq!(
            win_conf["bundle"]["windows"]["nsis"]["installerIcon"].as_str(),
            Some("icons/icon.ico"),
            "tauri.conf.json must set bundle.windows.nsis.installerIcon (A12-01)"
        );
        assert_eq!(
            win_conf["bundle"]["windows"]["nsis"]["uninstallerIcon"].as_str(),
            Some("icons/icon.ico"),
            "tauri.conf.json must set bundle.windows.nsis.uninstallerIcon (A12-01)"
        );

        let linux_raw = include_str!("../tauri.linux.conf.json");
        let linux_conf: serde_json::Value =
            serde_json::from_str(linux_raw).expect("parse tauri.linux.conf.json");
        let linux_icons: Vec<&str> = linux_conf["bundle"]["icon"]
            .as_array()
            .expect("tauri.linux.conf.json bundle.icon array")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(
            linux_icons.first().copied(),
            Some("icons/32x32.png"),
            "tauri.linux.conf.json must keep icons/32x32.png first for default_window_icon"
        );
        for req in [
            "icons/16x16.png",
            "icons/32x32.png",
            "icons/64x64.png",
            "icons/128x128.png",
            "icons/128x128@2x.png",
            "icons/icon.png",
        ] {
            assert!(
                linux_icons.contains(&req),
                "tauri.linux.conf.json missing {req} in bundle.icon"
            );
        }
    }

    #[test]
    fn options_ui_wires_icon_animation_toggle_and_reduced_motion_note() {
        let html = include_str!("../../ui/options.html");
        let js = include_str!("../../ui/options.js");
        assert!(
            html.contains(r#"id="icon-animation""#),
            "options.html must expose the icon-animation toggle"
        );
        assert!(
            html.contains(r#"id="reduced-motion-note""#),
            "options.html must explain OS reduced-motion override"
        );
        assert!(
            js.contains("icon_animation_enabled"),
            "options.js must persist icon_animation_enabled"
        );
        assert!(
            js.contains("reduced_motion_active"),
            "options.js must reflect reduced_motion_active"
        );
    }

    #[test]
    fn product_display_name_is_rusty_muse_everywhere() {
        let win_conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("parse tauri.conf");
        assert_eq!(
            win_conf["productName"].as_str(),
            Some("Rusty Muse"),
            "tauri.conf.json productName must be Rusty Muse"
        );
        assert_eq!(
            win_conf["identifier"].as_str(),
            Some("com.samer.musewrapper"),
            "tauri.conf.json identifier must stay com.samer.musewrapper for continuity"
        );

        let linux_conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.linux.conf.json"))
                .expect("parse tauri.linux.conf");
        let replaces: Vec<&str> = linux_conf["bundle"]["linux"]["deb"]["replaces"]
            .as_array()
            .expect("deb.replaces array")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert!(
            replaces.iter().any(|entry| entry.starts_with("muse ")),
            "deb.replaces must upgrade legacy muse deb cleanly"
        );

        let desktop = include_str!("../linux/rusty-muse.desktop");
        assert!(
            desktop.lines().any(|line| line == "Name=Rusty Muse"),
            "Linux desktop template must set Name=Rusty Muse"
        );

        let nsh = include_str!("../windows/installer-hooks.nsh");
        assert!(
            nsh.contains("SetLnkAppUserModelId")
                && nsh.contains("IsShortcutTarget")
                && nsh.contains("SHChangeNotify"),
            "NSIS hook must stamp AUMID, guard legacy cleanup, and flush shell icon cache"
        );

        assert_eq!(crate::tray::DEFAULT_TOOLTIP, "Rusty Muse");
        assert!(include_str!("../../ui/options.html").contains("<title>Rusty Options</title>"));
        assert!(include_str!("../../ui/update.html").contains("<title>Rusty Muse Update</title>"));
        let reconnect_html = include_str!("../../ui/reconnect.html");
        assert!(reconnect_html.contains("<title>Rusty Muse needs to reconnect</title>"));
    }

    // A16-04 + R21-01/R21-02: stable release.yml must verify Windows PE
    // ProductName, Design 2 icon, beta tag exclusion, job guard, AppRun env
    // guard, and repo hygiene rules across all workflows.
    #[test]
    fn release_workflow_and_nsis_hook_verify_pe_and_unquoted_legacy_uninstall() {
        let release_yml = include_str!("../../.github/workflows/release.yml");
        let build_yml = include_str!("../../.github/workflows/build.yml");
        let beta_yml = include_str!("../../.github/workflows/beta-release.yml");
        let gitignore = include_str!("../../.gitignore");
        let changelog = include_str!("../../CHANGELOG.md");

        assert!(
            release_yml.contains("Verify Windows exe ProductName and Design 2 icon resource"),
            "release.yml must verify Windows PE ProductName and Design 2 icon"
        );
        assert!(
            release_yml.contains("!v*-beta.*")
                && release_yml.contains("!contains(github.ref_name, '-beta.')"),
            "release.yml must exclude beta tags and guard jobs"
        );
        for (name, wf) in [
            ("build.yml", build_yml),
            ("beta-release.yml", beta_yml),
            ("release.yml", release_yml),
        ] {
            assert!(
                wf.contains("AppImage AppRun env override guard:"),
                "{name} must guard AppImage AppRun env overrides"
            );
            assert!(
                wf.contains("tracked tool or local-notes files are forbidden"),
                "{name} must block tracked tool dot folders"
            );
        }
        assert!(
            !gitignore.contains("!/.mlai/CONVENTIONS.md")
                && gitignore.contains("/.mlai/")
                && gitignore.contains("/.local-notes/"),
            ".gitignore must ignore .mlai and .local-notes without exceptions"
        );
        assert!(
            !changelog.contains("AUDIT-beta") && !changelog.contains("carbon.md"),
            "CHANGELOG.md must not contain internal audit report or model names"
        );
        let nsh = include_str!("../windows/installer-hooks.nsh");
        assert!(
            nsh.contains(r#"$R8 == "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe""#),
            "installer-hooks.nsh fallback must also match unquoted DisplayIcon"
        );
    }

    // Group 4: UI labels, reconnect wording, README and SECURITY must match the
    // persistent bearer token and optional stable named tunnel endpoint.
    #[test]
    fn ui_and_docs_match_persistent_bearer_and_stable_endpoint() {
        let options_html = include_str!("../../ui/options.html");
        let reconnect_html = include_str!("../../ui/reconnect.html");
        let reconnect_js = include_str!("../../ui/reconnect.js");
        let readme = include_str!("../../README.md");
        let security = include_str!("../../SECURITY.md");

        assert!(
            !options_html.contains("Session bearer token"),
            "options.html must not label the persistent bearer token as Session bearer token"
        );
        assert!(
            !reconnect_html.contains("bearer token have changed"),
            "reconnect.html must not claim the persistent bearer token changes on update"
        );
        assert!(
            !reconnect_js.contains("bearer token have changed"),
            "reconnect.js must not claim the persistent bearer token changes on update"
        );
        let reconnect_msg = crate::reconnect_ui::reconnect_message("1.2.0-beta.18");
        assert!(
            !reconnect_msg.contains("bearer token have changed"),
            "reconnect_message must not claim the persistent bearer token changes on update"
        );
        assert!(
            !readme.contains("bearer token both change on every"),
            "README must not claim the persistent bearer token changes on every restart"
        );
        assert!(
            !readme.contains("The Connector URL and the bearer token change on every"),
            "README Known limits must not claim the bearer token changes on every restart"
        );
        assert!(
            readme.contains("tunnel_hostname") && readme.contains("bridge-token.secret"),
            "README must document tunnel_hostname and bridge-token.secret persistence"
        );
        assert!(
            !security.contains("The main bearer token is never saved"),
            "SECURITY.md must document the persistent bearer token store"
        );
        assert!(
            security.contains("bridge-token.secret") && security.contains("tunnel-token.secret"),
            "SECURITY.md must document bridge-token.secret and tunnel-token.secret"
        );
        let testing = include_str!("../../TESTING.md");
        for row in [
            "Owner machine tests for 1.2.0-beta.18",
            "beta.18-A",
            "beta.18-B",
            "beta.18-C",
            "beta.18-D",
            "beta.18-E",
            "Owner machine tests for 1.2.0-beta.19",
            "beta.19-A",
            "beta.19-B",
            "beta.19-C",
            "beta.19-D",
            "beta.19-E",
            "Owner machine tests for 1.2.0-beta.20",
            "beta.20-A",
            "beta.20-B",
            "beta.20-C",
            "beta.20-D",
            "beta.20-E",
        ] {
            assert!(
                testing.contains(row),
                "TESTING.md must include hardware row {row}"
            );
        }
    }

    // Group 1: reproduce paste/type into Public hostname (and every sibling
    // editable Options field), blur to another field, trigger a background
    // Options state refresh, and prove the unsaved value stays intact.
    #[test]
    fn options_text_fields_preserve_unsaved_edits_across_blur_and_refresh() {
        let options_js = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("ui")
            .join("options.js");
        let harness = r#"
const fs = require("fs");
const vm = require("vm");
const assert = require("assert");

const scriptPath = process.argv[1];
const source = fs.readFileSync(scriptPath, "utf8");

function makeElement(id) {
  const listeners = {};
  const el = {
    id: id || "",
    value: "",
    checked: false,
    type: "text",
    textContent: "",
    innerHTML: "",
    placeholder: "",
    style: {},
    dataset: {},
    className: "",
    readOnly: false,
    autocomplete: "",
    children: [],
    get firstChild() { return this.children[0] || null; },
    setAttribute() {},
    select() {},
    appendChild(child) { this.children.push(child); return child; },
    removeChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      return child;
    },
    addEventListener(type, fn) {
      if (!listeners[type]) listeners[type] = [];
      listeners[type].push(fn);
    },
    dispatchEvent(evt) {
      const list = listeners[evt.type] || [];
      const payload = Object.assign({ target: el, currentTarget: el }, evt);
      for (const fn of list) fn(payload);
    },
  };
  return el;
}

const elements = new Map();
const doc = {
  activeElement: null,
  getElementById(id) {
    if (!elements.has(id)) elements.set(id, makeElement(id));
    return elements.get(id);
  },
  createElement(tag) { return makeElement(tag); },
};

let serverState = {
  version: "1.2.0-beta.19",
  platform: "windows",
  install_mode: "Windows NSIS",
  update_channel: "beta",
  update_check_enabled: true,
  destroy_enabled: false,
  hidden_threshold_minutes: 30,
  start_with_system: false,
  zoom_factor: 1.0,
  download_complete_dialog: true,
  icon_animation_enabled: true,
  reduced_motion_active: false,
  gpu_acceleration: true,
  mcp_port: 38451,
  mcp_running: true,
  mcp_endpoint: "http://127.0.0.1:38451/mcp",
  mcp_token: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  file_access_level: "read_only",
  file_approval_default: "allow",
  file_show_dotfiles: true,
  file_follow_symlinks: true,
  file_chunked_transfer: true,
  file_max_file_mb: 25,
  file_max_chunk_mb: 5,
  allowed_folders: ["C:\\Work"],
  computer_use_level: "off",
  computer_elevated_policy: "ask",
  computer_trusted_expiry: "30m",
  computer_trusted_expires_at: null,
  computer_trust_cooldown_until: null,
  computer_denied_apps: ["keepass.exe"],
  trusted_chats: [],
  allowed_apps: ["old.exe"],
  stable_endpoint: "usty.inventads.com",
  tunnel_auto_copy_url: false,
  tunnel: {
    enabled: true,
    state: "starting",
    binary_installed: true,
    pinned_version: "2026.12.2",
    download_percent: 0,
    downloaded_bytes: 0,
    total_bytes: 0,
    public_url: null,
    connector_url: null,
    health_ok: false,
    detail: "Starting tunnel...",
    url_rotates: false,
    stable_endpoint: "usty.inventads.com",
    auto_copied: false,
  },
};

const sandbox = {
  document: doc,
  navigator: { clipboard: { writeText: () => Promise.resolve() } },
  setInterval: () => 1,
  clearInterval: () => {},
  setTimeout: () => 1,
  clearTimeout: () => {},
  confirm: () => true,
  addEventListener: () => {},
  __TAURI_INTERNALS__: {
    invoke(cmd, args) {
      if (cmd === "options_get_state") return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
      if (cmd === "options_get_audit") return Promise.resolve([]);
      if (cmd === "options_set_stable_endpoint") {
        serverState.stable_endpoint = args.hostname || null;
        serverState.tunnel.stable_endpoint = args.hostname || null;
        return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
      }
      if (cmd === "options_set_allowed_apps") {
        serverState.allowed_apps = args.apps;
        return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
      }
      if (cmd === "options_set_denied_apps") {
        serverState.computer_denied_apps = args.apps;
        return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
      }
      return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
    },
  },
};
sandbox.window = sandbox;
sandbox.globalThis = sandbox;

async function flush() {
  for (let i = 0; i < 8; i++) await Promise.resolve();
}

(async () => {
  vm.runInNewContext(source, sandbox, { filename: scriptPath });
  await flush();

  const hostEl = doc.getElementById("stable-hostname");
  const tokenEl = doc.getElementById("stable-token");
  assert.strictEqual(hostEl.value, "usty.inventads.com", "initial load populates saved hostname");

  // Paste/type rusty.inventads.com, then click into tunnel token field (blur).
  doc.activeElement = hostEl;
  hostEl.value = "rusty.inventads.com";
  hostEl.dispatchEvent({ type: "input" });
  doc.activeElement = tokenEl;
  hostEl.dispatchEvent({ type: "blur" });

  // Background poll or notify_changed runs while user is in the token field.
  sandbox.__rustyOptionsRefresh();
  await flush();
  assert.strictEqual(
    hostEl.value,
    "rusty.inventads.com",
    "stable-hostname must keep unsaved value after blur and state refresh"
  );

  // Tunnel token field must also stay intact across blur and refresh.
  tokenEl.value = "eyJhIjoiMSIsInQiOiIyIiwicyI6IjMifQ==";
  tokenEl.dispatchEvent({ type: "input" });
  doc.activeElement = doc.getElementById("stable-save");
  tokenEl.dispatchEvent({ type: "blur" });
  sandbox.__rustyOptionsRefresh();
  await flush();
  assert.strictEqual(
    tokenEl.value,
    "eyJhIjoiMSIsInQiOiIyIiwicyI6IjMifQ==",
    "stable-token must stay intact across blur and state refresh"
  );

  // Sibling editable fields must also preserve unsaved edits across blur + refresh.
  const siblings = [
    ["allowed-apps", "notepad.exe\ncode"],
    ["denied-apps", "1password.exe"],
    ["trusted-chat-label", "Research chat"],
    ["hidden-threshold", "45"],
    ["mcp-port", "39000"],
    ["file-max-file-mb", "12"],
    ["file-max-chunk-mb", "3"],
  ];
  for (const [id, val] of siblings) {
    const el = doc.getElementById(id);
    doc.activeElement = el;
    el.value = val;
    el.dispatchEvent({ type: "input" });
    doc.activeElement = tokenEl;
    el.dispatchEvent({ type: "blur" });
  }
  sandbox.__rustyOptionsRefresh();
  await flush();
  for (const [id, val] of siblings) {
    assert.strictEqual(
      doc.getElementById(id).value,
      val,
      id + " must keep unsaved value across blur and state refresh"
    );
  }

  // Saving stable endpoint clears dirty state so future server updates sync again.
  doc.getElementById("stable-save").dispatchEvent({ type: "click" });
  await flush();
  assert.strictEqual(hostEl.value, "rusty.inventads.com");
  serverState.stable_endpoint = "next.inventads.com";
  doc.activeElement = null;
  sandbox.__rustyOptionsRefresh();
  await flush();
  assert.strictEqual(
    hostEl.value,
    "next.inventads.com",
    "after save clears dirty flag, subsequent server updates must populate stable-hostname"
  );
})().catch((err) => {
  console.error(err && err.stack ? err.stack : String(err));
  process.exit(1);
});
"#;
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(harness)
            .arg(&options_js)
            .output()
            .expect("run node to test ui/options.js");
        assert!(
            output.status.success(),
            "ui/options.js state sync test failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Group 2: provisioning command must be wired in main.rs, build.rs, and
    // capabilities/options.json only (never exposed to the remote main window).
    #[test]
    fn provisioning_command_is_wired_only_for_options_window() {
        let main_rs = include_str!("main.rs");
        let build_rs = include_str!("../build.rs");
        let options_cap = include_str!("../capabilities/options.json");
        let default_cap = include_str!("../capabilities/default.json");
        assert!(
            main_rs.contains("options::options_provision_cloud_endpoint"),
            "main.rs must register options_provision_cloud_endpoint"
        );
        assert!(
            build_rs.contains("options_provision_cloud_endpoint"),
            "build.rs must declare options_provision_cloud_endpoint"
        );
        assert!(
            options_cap.contains("allow-options-provision-cloud-endpoint"),
            "capabilities/options.json must allow options_provision_cloud_endpoint"
        );
        assert!(
            !default_cap.contains("provision"),
            "remote main window capability must never allow provisioning"
        );
    }

    fn strip_html_tags(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut in_tag = false;
        for ch in input.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => {
                    in_tag = false;
                    out.push(' ');
                }
                _ if !in_tag => out.push(ch),
                _ => {}
            }
        }
        out
    }

    // Group 3: Options connection section presents the three plain-word choices
    // with zero jargon in choices 1 & 2 and the exact advanced-user copy in choice 3.
    #[test]
    fn connection_choice_ux_uses_plain_words_and_three_choices() {
        let html = include_str!("../../ui/options.html");
        let section_start = html
            .find(r#"id="connection-section""#)
            .expect("options.html must define #connection-section");
        let section_rest = &html[section_start..];
        let section_end = section_rest
            .find("</section>")
            .expect("#connection-section must close");
        let section = &section_rest[..section_end];

        let cloud_pos = section
            .find(r#"id="choice-cloud""#)
            .expect("missing #choice-cloud");
        let quick_pos = section
            .find(r#"id="choice-quick""#)
            .expect("missing #choice-quick");
        let own_pos = section
            .find(r#"id="choice-own""#)
            .expect("missing #choice-own");
        assert!(
            cloud_pos < quick_pos && quick_pos < own_pos,
            "choices must appear in order: cloud, quick, own"
        );

        let before_own_text = strip_html_tags(&section[..own_pos]).to_ascii_lowercase();
        for jargon in ["tunnel", "hostname", "endpoint", "provisioning", "bearer"] {
            assert!(
                !before_own_text.contains(jargon),
                "plain-word connection UI before Use my own connection must not contain jargon {jargon:?}"
            );
        }

        let cloud_block = &section[cloud_pos..quick_pos];
        assert!(cloud_block.contains("Connect once with the cloud (recommended)"));
        assert!(
            cloud_block.contains(
                "Connect once through our cloud service and stay connected. Closing and reopening Rusty will not interrupt the connection, and you will not have to paste anything again. Needs internet."
            ),
            "choice 1 must carry the prominent cloud explanation"
        );
        assert!(cloud_block.contains(r#"id="cloud-invite-code""#));
        assert!(cloud_block.contains("Access code"));
        assert!(cloud_block.to_ascii_lowercase().contains("early testers"));

        let quick_block = &section[quick_pos..own_pos];
        assert!(quick_block.contains("Private quick connection"));
        assert!(
            quick_block.contains(
                "Nothing leaves this computer except the connection itself, but the address changes every time Rusty restarts, so you will paste a new link into Muse after every restart."
            ),
            "choice 2 must explain the private quick connection tradeoff"
        );
        assert!(quick_block.contains(r#"id="quick-connect""#));
        assert!(quick_block.contains(r#"id="tunnel-auto-copy""#));

        let own_block = &section[own_pos..];
        assert!(own_block.contains("Use my own connection"));
        assert!(
            own_block.contains(
                "For advanced users. Create your own Cloudflare tunnel, or an equivalent server setup, point its public hostname at Rusty on this computer"
            ),
            "choice 3 must carry the advanced-user explanation"
        );
        assert!(
            own_block.contains("You manage the domain, the tunnel and its security yourself."),
            "choice 3 must note self-management"
        );
        assert!(own_block.contains(r#"id="stable-hostname""#));
        assert!(own_block.contains(r#"id="stable-token""#));
        assert!(own_block.contains(r#"id="stable-save""#));
        assert!(own_block.contains(r#"id="stable-clear""#));
        assert!(
            !own_block.contains("<a "),
            "choice 3 must not include a placeholder docs link"
        );
    }

    // Group 3: verify access code blur safety, zero auto-provisioning, hidden
    // access code prompt for existing stable users (own or cloud), and disabled
    // state staying untouched in ui/options.js via Node.
    #[test]
    fn connection_choice_ux_js_behavior_in_node() {
        let options_js = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("ui")
            .join("options.js");
        let harness = r#"
const fs = require("fs");
const vm = require("vm");
const assert = require("assert");

const scriptPath = process.argv[1];
const source = fs.readFileSync(scriptPath, "utf8");

function makeElement(id) {
  const listeners = {};
  const el = {
    id: id || "",
    value: "",
    checked: false,
    disabled: false,
    type: "text",
    textContent: "",
    innerHTML: "",
    placeholder: "",
    style: {},
    dataset: {},
    className: "",
    readOnly: false,
    autocomplete: "",
    children: [],
    get firstChild() { return this.children[0] || null; },
    setAttribute() {},
    select() {},
    appendChild(child) { this.children.push(child); return child; },
    removeChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      return child;
    },
    addEventListener(type, fn) {
      if (!listeners[type]) listeners[type] = [];
      listeners[type].push(fn);
    },
    dispatchEvent(evt) {
      const list = listeners[evt.type] || [];
      const payload = Object.assign({ target: el, currentTarget: el }, evt);
      for (const fn of list) fn(payload);
    },
  };
  return el;
}

function makeBaseState(overrides) {
  return Object.assign({
    version: "1.2.0-beta.20",
    platform: "windows",
    install_mode: "Windows NSIS",
    update_channel: "beta",
    update_check_enabled: true,
    destroy_enabled: false,
    hidden_threshold_minutes: 30,
    start_with_system: false,
    zoom_factor: 1.0,
    download_complete_dialog: true,
    icon_animation_enabled: true,
    reduced_motion_active: false,
    gpu_acceleration: true,
    mcp_port: 38451,
    mcp_running: true,
    mcp_endpoint: "http://127.0.0.1:38451/mcp",
    mcp_token: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    file_access_level: "read_only",
    file_approval_default: "allow",
    file_show_dotfiles: true,
    file_follow_symlinks: true,
    file_chunked_transfer: true,
    file_max_file_mb: 25,
    file_max_chunk_mb: 5,
    allowed_folders: ["C:\\Work"],
    computer_use_level: "off",
    computer_elevated_policy: "ask",
    computer_trusted_expiry: "30m",
    computer_trusted_expires_at: null,
    computer_trust_cooldown_until: null,
    computer_denied_apps: [],
    trusted_chats: [],
    allowed_apps: [],
    stable_endpoint: null,
    tunnel_provisioned: false,
    tunnel_auto_copy_url: false,
    tunnel: {
      enabled: false,
      state: "disabled",
      binary_installed: false,
      pinned_version: "2026.12.2",
      download_percent: 0,
      downloaded_bytes: 0,
      total_bytes: 0,
      public_url: null,
      connector_url: null,
      health_ok: false,
      detail: "Disabled",
      url_rotates: false,
      stable_endpoint: null,
      auto_copied: false,
    },
  }, overrides || {});
}

async function flush() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
}

function boot(initialState) {
  const elements = new Map();
  const doc = {
    activeElement: null,
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, makeElement(id));
      return elements.get(id);
    },
    createElement(tag) { return makeElement(tag); },
  };
  let serverState = JSON.parse(JSON.stringify(initialState));
  const calls = [];
  const sandbox = {
    document: doc,
    navigator: { clipboard: { writeText: () => Promise.resolve() } },
    setInterval: () => 1,
    clearInterval: () => {},
    setTimeout: () => 1,
    clearTimeout: () => {},
    confirm: () => true,
    addEventListener: () => {},
    __TAURI_INTERNALS__: {
      invoke(cmd, args) {
        calls.push({ cmd, args });
        if (cmd === "options_get_state") return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
        if (cmd === "options_get_audit") return Promise.resolve([]);
        if (cmd === "options_provision_cloud_endpoint") {
          serverState.stable_endpoint = "u-112233445566.inventads.com";
          serverState.tunnel_provisioned = true;
          serverState.tunnel.enabled = true;
          serverState.tunnel.state = "ready";
          serverState.tunnel.stable_endpoint = serverState.stable_endpoint;
          serverState.tunnel.connector_url = "https://u-112233445566.inventads.com/mcp";
          return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
        }
        return Promise.resolve(JSON.parse(JSON.stringify(serverState)));
      },
    },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;
  vm.runInNewContext(source, sandbox, { filename: scriptPath });
  return { doc, sandbox, calls, getState: () => serverState };
}

(async () => {
  // Case 1: Fresh disabled user sees access code gate, never auto-provisions,
  // access code survives blur + refresh, and clicking Connect once provisions.
  const fresh = boot(makeBaseState());
  await flush();
  assert.strictEqual(
    fresh.calls.filter((c) => c.cmd === "options_provision_cloud_endpoint").length,
    0,
    "must never auto-provision on load"
  );
  assert.strictEqual(
    fresh.calls.filter((c) => c.cmd === "options_tunnel_action").length,
    0,
    "disabled connection must stay disabled on load"
  );
  assert.notStrictEqual(
    fresh.doc.getElementById("cloud-gate-box").style.display,
    "none",
    "fresh user must see the access code box inside Connect once"
  );
  const codeEl = fresh.doc.getElementById("cloud-invite-code");
  fresh.doc.activeElement = codeEl;
  codeEl.value = "EARLY-BETA-2026";
  codeEl.dispatchEvent({ type: "input" });
  fresh.doc.activeElement = fresh.doc.getElementById("stable-hostname");
  codeEl.dispatchEvent({ type: "blur" });
  fresh.sandbox.__rustyOptionsRefresh();
  await flush();
  assert.strictEqual(
    codeEl.value,
    "EARLY-BETA-2026",
    "cloud-invite-code must not drop characters across blur and state refresh"
  );

  fresh.doc.getElementById("cloud-connect").dispatchEvent({ type: "click" });
  await flush();
  const provCalls = fresh.calls.filter((c) => c.cmd === "options_provision_cloud_endpoint");
  assert.strictEqual(provCalls.length, 1, "clicking Connect once must invoke provisioning once");
  assert.strictEqual(provCalls[0].args.inviteCode, "EARLY-BETA-2026");
  assert.strictEqual(
    fresh.doc.getElementById("cloud-gate-box").style.display,
    "none",
    "after provisioning succeeds, access code prompt hides"
  );
  assert.strictEqual(
    fresh.doc.getElementById("choice-cloud-badge").style.display,
    "inline-block",
    "cloud choice badge must show Active after provisioning"
  );

  // Case 2: Existing own stable endpoint user (Samer) sees NO access code prompt.
  const ownState = makeBaseState({
    stable_endpoint: "rusty.inventads.com",
    tunnel_provisioned: false,
  });
  ownState.tunnel.enabled = true;
  ownState.tunnel.state = "ready";
  ownState.tunnel.stable_endpoint = "rusty.inventads.com";
  ownState.tunnel.connector_url = "https://rusty.inventads.com/mcp";
  const own = boot(ownState);
  await flush();
  assert.strictEqual(
    own.doc.getElementById("cloud-gate-box").style.display,
    "none",
    "existing own stable endpoint user must see no access code prompt"
  );
  assert.strictEqual(
    own.doc.getElementById("choice-own-badge").style.display,
    "inline-block",
    "own choice badge must show Active for existing manual endpoint"
  );
  assert.strictEqual(
    own.calls.filter((c) => c.cmd === "options_provision_cloud_endpoint").length,
    0,
    "existing own stable user must never auto-provision"
  );
})().catch((err) => {
  console.error(err && err.stack ? err.stack : String(err));
  process.exit(1);
});
"#;
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(harness)
            .arg(&options_js)
            .output()
            .expect("run node to test Group 3 connection choices");
        assert!(
            output.status.success(),
            "Group 3 options.js test failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
