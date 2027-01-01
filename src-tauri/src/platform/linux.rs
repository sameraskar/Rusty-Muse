//! Linux implementations behind `cfg(target_os = "linux")`.
//!
//! The webview is WebKitGTK. Zoom keys and crash handling are attached to the
//! GTK window and its WebView widget; downloads, new windows and permission
//! answers live partly on the Tauri builder and partly on the WebView signals.
//! Screenshot uses the GTK way of reading the screen, so it works on an X11
//! session and degrades to a clear error on Wayland, where a client cannot
//! read the screen. Microphone permission is granted for the muse hosts only,
//! exactly like the Windows permission handler. The startup environment
//! switches for Wayland with the proprietary NVIDIA driver are decided and set
//! here too.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gtk::glib::object::{Cast, IsA, ObjectExt};
use gtk::prelude::*;
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Manager, Url, WebviewWindow, WebviewWindowBuilder};
use webkit2gtk::{PermissionRequestExt, SettingsExt, WebViewExt};

use crate::linux_render::{
    self, LinuxSession, ResetDecision, ResetLoopTracker, SafeModeSource, StartupEnvContext,
    WebProcessExitKind,
};
use crate::state::{AppCore, Phase, WINDOW_LABEL};

struct LinuxRenderRuntime {
    safe_mode_active: bool,
    software_rendering: bool,
    summary: String,
}

static RENDER_RUNTIME: OnceLock<LinuxRenderRuntime> = OnceLock::new();
static RESET_EPOCH: OnceLock<Instant> = OnceLock::new();
static RESET_TRACKER: Mutex<Option<ResetLoopTracker>> = Mutex::new(None);
static RECOVERY_OPEN: AtomicBool = AtomicBool::new(false);

fn default_linux_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;
    Some(base.join("com.samer.musewrapper").join("config.json"))
}

/// True when the active GTK session is Wayland (honoring `GDK_BACKEND`).
pub fn is_wayland_session() -> bool {
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let gdk_backend = std::env::var("GDK_BACKEND").ok();
    linux_render::detect_session(
        session_type.as_deref(),
        wayland_display.as_deref(),
        gdk_backend.as_deref(),
    ) == LinuxSession::Wayland
}

/// True when Linux Safe Mode was activated for this process via `--safe-mode`
/// or persisted `linux_safe_mode: true`.
pub fn linux_safe_mode_active() -> bool {
    RENDER_RUNTIME
        .get()
        .is_some_and(|runtime| runtime.safe_mode_active)
}

fn software_rendering_active() -> bool {
    RENDER_RUNTIME
        .get()
        .is_some_and(|runtime| runtime.software_rendering)
}

/// Short non-secret summary of the active Linux rendering mode for Options UI
/// and crash-recovery diagnostics.
pub fn linux_render_summary() -> String {
    RENDER_RUNTIME
        .get()
        .map(|runtime| runtime.summary.clone())
        .unwrap_or_else(|| "default".to_string())
}

/// Decides and applies pre-GTK Linux rendering switches once at startup.
///
/// Working Intel/AMD/Nouveau Wayland desktops and all X11 desktops receive
/// zero overrides by default. Wayland with the proprietary NVIDIA driver
/// disables explicit sync, DMA-BUF and accelerated compositing (respecting any
/// user-set variable). Explicit Safe Mode (`--safe-mode` or `linux_safe_mode`
/// in config) adds XWayland fallback when `DISPLAY` is available.
pub fn apply_linux_startup_workarounds() {
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let gdk_backend = std::env::var("GDK_BACKEND").ok();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".to_string());
    let has_x11_display = std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty());
    let is_appimage = std::env::var_os("APPIMAGE").is_some_and(|value| !value.is_empty());

    let session = linux_render::detect_session(
        session_type.as_deref(),
        wayland_display.as_deref(),
        gdk_backend.as_deref(),
    );
    let nvidia = linux_render::nvidia_driver_present(
        Path::new("/proc/driver/nvidia/version"),
        Path::new("/sys/module/nvidia"),
        Path::new("/sys/module/nvidia_drm"),
    );
    let cli_override = linux_render::parse_safe_mode_cli_flag(std::env::args());
    let config_flags = default_linux_config_path()
        .map(|path| crate::config::load_linux_render_flags(&path))
        .unwrap_or_default();
    let safe_mode_source = linux_render::resolve_safe_mode_source(
        cli_override,
        config_flags.linux_safe_mode,
        config_flags.gpu_acceleration,
    );

    let ctx = StartupEnvContext {
        session,
        nvidia_proprietary: nvidia,
        has_x11_display,
        safe_mode_source,
        is_appimage,
    };
    let plan = linux_render::plan_startup_env(&ctx, |name| {
        std::env::var_os(name).is_some_and(|value| !value.is_empty())
    });
    for &(name, value) in &plan.assignments {
        std::env::set_var(name, value);
    }

    let summary = linux_render::format_render_summary(&ctx, &plan);
    let software_rendering = plan.safe_mode_active
        || safe_mode_source == SafeModeSource::ConfigGpuOff
        || !plan.assignments.is_empty();
    let _ = RENDER_RUNTIME.set(LinuxRenderRuntime {
        safe_mode_active: plan.safe_mode_active,
        software_rendering,
        summary: summary.clone(),
    });

    let names: Vec<&str> = plan.assignments.iter().map(|(name, _)| *name).collect();
    if plan.safe_mode_active {
        let applied = if names.is_empty() {
            "none (user env kept)".to_string()
        } else {
            names.join(", ")
        };
        log::info!(
            "Linux safe mode active (source={safe_mode_source:?}): {applied}; {summary}, desktop={desktop}, appimage={is_appimage}"
        );
    } else if !names.is_empty()
        && ctx.session == LinuxSession::Wayland
        && ctx.nvidia_proprietary
        && safe_mode_source == SafeModeSource::None
    {
        log::info!("Wayland NVIDIA workaround applied: {}", names.join(", "));
        log::info!("Linux render startup: {summary}, desktop={desktop}, appimage={is_appimage}");
    } else if !names.is_empty() {
        log::info!(
            "Linux software rendering applied (source={safe_mode_source:?}): {}; {summary}, desktop={desktop}, appimage={is_appimage}",
            names.join(", ")
        );
    } else {
        log::info!(
            "Linux render startup: {summary}, desktop={desktop}, appimage={is_appimage}, overrides=none"
        );
    }
}

/// Linux has no equivalent global flag to read, so this is false and the exit
/// path keeps its normal tray semantics.
pub fn system_is_shutting_down() -> bool {
    false
}

/// Linux has no WebView2 suspend call, so hiding stops at the window level.
/// The documented cost is a resident page that keeps its renderer alive.
pub fn suspend(_window: &WebviewWindow) {}

pub fn resume(_window: &WebviewWindow) {}

/// Whether the desktop accepted a tray icon at startup. Some sessions, a stock
/// GNOME without the AppIndicator extension for one, have no tray protocol. With
/// no tray there is nothing to restore a hidden window from, so closing quits
/// and hiding is refused.
static TRAY_AVAILABLE: AtomicBool = AtomicBool::new(true);

pub fn tray_available() -> bool {
    TRAY_AVAILABLE.load(Ordering::SeqCst)
}

pub fn set_tray_available(available: bool) {
    TRAY_AVAILABLE.store(available, Ordering::SeqCst);
}

static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);
static REDUCED_MOTION_WATCHED: AtomicBool = AtomicBool::new(false);

fn refresh_reduced_motion_on_main() -> bool {
    let Some(settings) = gtk::Settings::default() else {
        return false;
    };
    let reduced = !settings.is_gtk_enable_animations();
    REDUCED_MOTION.store(reduced, Ordering::SeqCst);
    if !REDUCED_MOTION_WATCHED.swap(true, Ordering::SeqCst) {
        settings.connect_notify(Some("gtk-enable-animations"), |settings, _| {
            let reduced = !settings.is_gtk_enable_animations();
            REDUCED_MOTION.store(reduced, Ordering::SeqCst);
        });
    }
    reduced
}

/// Respects the desktop's GTK animation preference without ever blocking a
/// background thread on the GTK main loop.
pub fn prefers_reduced_motion() -> bool {
    if gtk::is_initialized_main_thread() {
        refresh_reduced_motion_on_main()
    } else {
        REDUCED_MOTION.load(Ordering::SeqCst)
    }
}

/// Pre-rendered `(tray_size, window_size)` for Linux AppIndicator and GTK
/// window icons.
pub fn preferred_icon_sizes() -> (u16, u16) {
    (32, 48)
}

/// Applies the pre-rendered morph frame to the GTK window icon (best effort
/// per desktop compositor).
pub fn set_window_icon_frame(window: &WebviewWindow, frame: usize) {
    let (_, window_size) = preferred_icon_sizes();
    let img = crate::icon_anim::frame_bank().image(window_size, frame);
    if let Err(error) = window.set_icon(img) {
        log::debug!("could not swap the window icon: {error}");
    }
}

/// True only when tray construction succeeded AND a StatusNotifierWatcher host
/// owns the D-Bus name on the session bus (F-02).
pub fn linux_tray_usable(build_ok: bool, watcher_present: bool) -> bool {
    build_ok && watcher_present
}

/// Checks whether a desktop StatusNotifierWatcher owns its D-Bus name.
/// `libayatana-appindicator3` returns success from `tray::build` even when
/// GNOME Shell has no AppIndicator extension, so without this check closing
/// the window would hide it with no tray icon to restore it.
pub fn status_notifier_watcher_present() -> bool {
    let Ok(connection) =
        gtk::gio::bus_get_sync(gtk::gio::BusType::Session, gtk::gio::Cancellable::NONE)
    else {
        log::warn!("could not connect to session D-Bus to check for a tray host");
        return false;
    };
    let reply_type = gtk::glib::VariantTy::new("(b)").ok();
    for bus_name in [
        "org.kde.StatusNotifierWatcher",
        "org.ayatana.StatusNotifierWatcher",
    ] {
        let params = (bus_name,).to_variant();
        let result = connection.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&params),
            reply_type,
            gtk::gio::DBusCallFlags::NONE,
            500,
            gtk::gio::Cancellable::NONE,
        );
        match result {
            Ok(reply) => {
                if reply.child_value(0).get::<bool>().unwrap_or(false) {
                    log::info!("tray host detected on D-Bus: {bus_name}");
                    return true;
                }
            }
            Err(error) => {
                log::warn!("D-Bus NameHasOwner failed for {bus_name}: {error}");
            }
        }
    }
    log::warn!(
        "no StatusNotifierWatcher registered on session D-Bus; treating tray as unavailable"
    );
    false
}

/// Tracks active Linux download targets so a cancelled download whose finished
/// event reports `path: None` still releases its reserved filename (F-07).
static ACTIVE_LINUX_DOWNLOADS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

fn record_linux_download(url: &Url, target: &Path) {
    if let Ok(mut list) = ACTIVE_LINUX_DOWNLOADS.lock() {
        list.push((url.to_string(), target.to_path_buf()));
    }
}

fn take_linux_download(url: &Url, finished_path: Option<&Path>) -> Option<PathBuf> {
    let key = url.to_string();
    let mut list = ACTIVE_LINUX_DOWNLOADS.lock().ok()?;
    let index = finished_path
        .and_then(|target| {
            list.iter()
                .position(|(seen, path)| seen == &key && path == target)
        })
        .or_else(|| list.iter().rposition(|(seen, _)| seen == &key))?;
    Some(list.remove(index).1)
}

pub fn clear_download_tracking() {
    if let Ok(mut list) = ACTIVE_LINUX_DOWNLOADS.lock() {
        list.clear();
    }
}

/// Runs the work on the GTK main loop and waits for its answer, so GTK calls
/// are safe from the updater and download threads as well as the window thread.
pub fn on_main<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if gtk::glib::MainContext::default().is_owner() {
        return Some(work());
    }
    let (tx, rx) = mpsc::channel();
    gtk::glib::MainContext::default().invoke(move || {
        let _ = tx.send(work());
    });
    rx.recv().ok()
}

/// Scheme and host of a download URL only, never its path or query string, for
/// log lines and failure messages.
pub fn download_origin(url: &Url) -> String {
    match url.host_str() {
        Some(host) => format!("{}://{host}", url.scheme()),
        None => url.scheme().to_string(),
    }
}

/// The save name for a Linux download. wry builds the destination from the name
/// WebKitGTK suggests from the response (Content-Disposition, or the URL's last
/// segment), so a real suggested name wins over the URL path, which on muse.ai
/// blob downloads has no file name. The generic "download" placeholder falls
/// through to the URL name and then to "download" itself.
pub fn download_save_name(destination: &Path, url: &Url) -> String {
    let suggested = destination
        .file_name()
        .map(|name| crate::downloads::clean_file_name(&name.to_string_lossy()))
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("download"));
    suggested.unwrap_or_else(|| {
        crate::webview_hooks::cleaned_or_default(&crate::downloads::file_name_from_url(url))
    })
}

/// Attaches the handlers that on Windows live in `webview_hooks::install`. On
/// Linux the Tauri builder is the layer that sees downloads and new windows,
/// so they are wired here, before the webview exists. The decisions are the
/// shared ones the Windows hooks use: the same name cleaning, the same free
/// name reservation, the same external link opener and scheme check.
pub fn add_webview_handlers<M: Manager<tauri::Wry>>(
    mut builder: WebviewWindowBuilder<'_, tauri::Wry, M>,
    app: AppHandle<tauri::Wry>,
    downloads_dir: PathBuf,
) -> WebviewWindowBuilder<'_, tauri::Wry, M> {
    let download_app = app.clone();
    builder = builder.on_download(move |_webview, event| match event {
        DownloadEvent::Requested { url, destination } => {
            let file_name = download_save_name(destination, &url);
            let target = crate::downloads::live_target(&downloads_dir, &file_name);
            log::info!(
                "download requested: {} -> {file_name}",
                download_origin(&url)
            );
            record_linux_download(&url, &target);
            crate::downloads::download_started();
            *destination = target;
            true
        }
        DownloadEvent::Finished { url, path, success } => {
            let tracked = take_linux_download(&url, path.as_deref());
            if let Some(path) = path.as_ref() {
                crate::downloads::release(path);
            }
            if let Some(tracked_path) = tracked.as_ref() {
                crate::downloads::release(tracked_path);
            }
            crate::downloads::download_finished();
            if success {
                let name = path
                    .as_ref()
                    .or(tracked.as_ref())
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "download".to_string());
                log::info!("download finished: {name}");
                report_download_done(&download_app, &name);
            } else {
                let name = path
                    .as_ref()
                    .or(tracked.as_ref())
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| crate::downloads::file_name_from_url(&url));
                log::warn!("download failed: {} {name}", download_origin(&url));
                crate::notify::toast(&download_app, "Download failed", &name);
            }
            true
        }
        // A variant added by a later Tauri keeps the default allow.
        _ => true,
    });

    // A new window request is an external page by definition: the allowlist
    // covers in-page navigation, and sign-in flows stay in the window because
    // they navigate this webview. B10 and its 1.1.4 extension: every new
    // window, partner hosts included, goes to the default browser and the chat
    // and the draft stay where they are.
    builder = builder.on_new_window(move |url, _features| {
        crate::webview_hooks::open_blocked(&app, &url);
        tauri::webview::NewWindowResponse::Deny
    });

    builder
}

pub fn after_window_built(window: &WebviewWindow, app: &AppHandle) {
    install_zoom_keys(window, app);
    attach_webview_signals(window, app);
}

/// Pure zoom-key decision for Linux. Ignores Ctrl+Alt, AltGr (`MOD5_MASK`),
/// Super and Meta so keyboard layouts typing `@`, `{` and `}` never trigger
/// page zoom (B9, F-09).
pub fn linux_zoom_command(
    key_name: &str,
    ctrl: bool,
    alt: bool,
    altgr_mod5: bool,
    super_or_meta: bool,
) -> Option<crate::zoom::KeyCommand> {
    if !ctrl || alt || altgr_mod5 || super_or_meta {
        return None;
    }
    match key_name {
        "equal" | "plus" | "KP_Add" => Some(crate::zoom::KeyCommand::In),
        "minus" | "KP_Subtract" => Some(crate::zoom::KeyCommand::Out),
        "0" | "KP_0" => Some(crate::zoom::KeyCommand::Reset),
        _ => None,
    }
}

/// The GTK way to the zoom keys: the window sees every key press before the
/// webview, so the decision and the config stay the same single source the
/// Windows hooks use. Ctrl plus Alt, AltGr (Mod5), Super or Meta is left alone,
/// matching the AltGr rule on Windows (B9, F-09).
pub fn install_zoom_keys(window: &WebviewWindow, app: &AppHandle) {
    let gtk_window = match window.gtk_window() {
        Ok(gtk_window) => gtk_window,
        Err(error) => {
            log::warn!("no gtk window for the zoom keys: {error}");
            return;
        }
    };
    let app = app.clone();
    gtk_window.connect_key_press_event(move |_window, event| {
        let state = event.state();
        let ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
        let alt = state.contains(gtk::gdk::ModifierType::MOD1_MASK);
        let altgr_mod5 = state.contains(gtk::gdk::ModifierType::MOD5_MASK);
        let super_or_meta = state.contains(gtk::gdk::ModifierType::SUPER_MASK)
            || state.contains(gtk::gdk::ModifierType::META_MASK);
        let name = event.keyval().name();
        let name = name.as_deref().unwrap_or("");
        match linux_zoom_command(name, ctrl, alt, altgr_mod5, super_or_meta) {
            Some(crate::zoom::KeyCommand::In) => {
                crate::zoom::step(&app, true, "key");
                gtk::glib::Propagation::Stop
            }
            Some(crate::zoom::KeyCommand::Out) => {
                crate::zoom::step(&app, false, "key");
                gtk::glib::Propagation::Stop
            }
            Some(crate::zoom::KeyCommand::Reset) => {
                crate::zoom::reset(&app, "key");
                gtk::glib::Propagation::Stop
            }
            None => gtk::glib::Propagation::Proceed,
        }
    });
}

/// Finds the WebView widget under the GTK window and attaches layout sync,
/// crash-loop protection and permission signals immediately when present,
/// falling back to a short main-loop poll if the child is still mounting.
fn attach_webview_signals(window: &WebviewWindow, app: &AppHandle) {
    let gtk_window = match window.gtk_window() {
        Ok(gtk_window) => gtk_window,
        Err(error) => {
            log::warn!("no gtk window for the webview signals: {error}");
            return;
        }
    };
    if let Some(webview) = find_webview(&gtk_window) {
        attach_signals(&gtk_window, &webview, app);
        return;
    }
    let app = app.clone();
    let mut tries = 0;
    gtk::glib::timeout_add_local(Duration::from_millis(100), move || {
        tries += 1;
        if let Some(webview) = find_webview(&gtk_window) {
            attach_signals(&gtk_window, &webview, &app);
            return gtk::glib::ControlFlow::Break;
        }
        if tries >= 50 {
            log::warn!(
                "the webview widget never appeared, crash and permission handlers are not installed"
            );
            return gtk::glib::ControlFlow::Break;
        }
        gtk::glib::ControlFlow::Continue
    });
}

fn apply_webview_fill_properties(webview: &webkit2gtk::WebView) {
    webview.set_hexpand(true);
    webview.set_vexpand(true);
    webview.set_halign(gtk::Align::Fill);
    webview.set_valign(gtk::Align::Fill);
    if let Some(parent_box) = webview
        .parent()
        .and_then(|parent| parent.downcast::<gtk::Box>().ok())
    {
        parent_box.set_child_packing(webview, true, true, 0, gtk::PackType::Start);
    }
}

fn sync_webview_allocation(
    gtk_window: &gtk::ApplicationWindow,
    webview: &webkit2gtk::WebView,
    force_redraw: bool,
) {
    let container_alloc = webview
        .parent()
        .and_then(|parent| parent.downcast::<gtk::Widget>().ok())
        .map(|parent| parent.allocation())
        .unwrap_or_else(|| gtk_window.allocation());
    let web_alloc = webview.allocation();
    if let Some((target_w, target_h)) = linux_render::compute_webview_allocation(
        container_alloc.width(),
        container_alloc.height(),
        web_alloc.width(),
        web_alloc.height(),
    ) {
        log::info!(
            "Linux WebView allocation mismatch (container={}x{}, webview={}x{}, scale={}); syncing to {}x{}",
            container_alloc.width(),
            container_alloc.height(),
            web_alloc.width(),
            web_alloc.height(),
            gtk_window.scale_factor(),
            target_w,
            target_h
        );
        apply_webview_fill_properties(webview);
        let rect =
            gtk::Allocation::new(container_alloc.x(), container_alloc.y(), target_w, target_h);
        webview.size_allocate(&rect);
        webview.queue_resize();
        webview.queue_draw();
    } else if force_redraw {
        webview.queue_resize();
        webview.queue_draw();
    }
}

/// Schedules a GTK layout sync for the main WebView after Tauri window resize
/// or scale factor changes.
pub fn sync_webview_layout(app: &AppHandle) {
    let app_handle = app.clone();
    gtk::glib::idle_add_local_once(move || {
        let Some(window) = app_handle.get_webview_window(WINDOW_LABEL) else {
            return;
        };
        let Ok(gtk_window) = window.gtk_window() else {
            return;
        };
        if let Some(webview) = find_webview(&gtk_window) {
            sync_webview_allocation(&gtk_window, &webview, true);
        }
    });
}

fn monotonic_ms() -> u64 {
    let elapsed = RESET_EPOCH.get_or_init(Instant::now).elapsed();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn reset_loop_tracker() {
    if let Ok(mut guard) = RESET_TRACKER.lock() {
        if let Some(tracker) = guard.as_mut() {
            tracker.reset();
        }
    }
}

fn classify_termination_reason(
    reason: webkit2gtk::WebProcessTerminationReason,
) -> WebProcessExitKind {
    match reason {
        webkit2gtk::WebProcessTerminationReason::Crashed => WebProcessExitKind::Crashed,
        webkit2gtk::WebProcessTerminationReason::ExceededMemoryLimit => {
            WebProcessExitKind::ExceededMemoryLimit
        }
        webkit2gtk::WebProcessTerminationReason::TerminatedByApi => {
            WebProcessExitKind::TerminatedByApi
        }
        _ => WebProcessExitKind::Unknown,
    }
}

pub fn relaunch_in_safe_mode(app: &AppHandle) {
    crate::windowing::change_config(app, |cfg| cfg.linux_safe_mode = true);
    let current_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            log::error!("could not resolve current executable for safe-mode relaunch: {error}");
            crate::dialogs::tell(
                "Rusty Muse safe mode",
                "Safe Mode was saved to config.json, but automatic relaunch could not find the executable. Quit and launch Rusty Muse again (or pass --safe-mode).",
            );
            return;
        }
    };
    let appimage_env = std::env::var("APPIMAGE").ok();
    let target_exe = linux_render::relaunch_executable(appimage_env.as_deref(), &current_exe);
    let ld_path = std::env::var("LD_LIBRARY_PATH").ok();
    let appdir = std::env::var("APPDIR").ok();
    let cleaned_ld = linux_render::sanitize_ld_library_path(ld_path.as_deref(), appdir.as_deref());

    let pid = std::process::id().to_string();
    let wait_script = linux_render::safe_mode_wait_script();
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(wait_script)
        .arg("--")
        .arg(&pid)
        .arg(&target_exe)
        .arg(linux_render::SAFE_MODE_ARG)
        .env_remove("APPDIR")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cleaned_ld {
        Some(value) => {
            cmd.env("LD_LIBRARY_PATH", value);
        }
        None => {
            cmd.env_remove("LD_LIBRARY_PATH");
        }
    }

    match cmd.spawn() {
        Ok(_) => {
            log::info!("spawned detached safe-mode relaunch helper; quitting current instance");
            let quit_app = app.clone();
            let _ = app.run_on_main_thread(move || crate::windowing::quit(&quit_app));
        }
        Err(error) => {
            log::error!("failed to spawn safe-mode relaunch helper: {error}");
            crate::dialogs::tell(
                "Rusty Muse safe mode",
                "Safe Mode was saved to config.json, but automatic relaunch failed. Quit and launch Rusty Muse again (or pass --safe-mode).",
            );
        }
    }
}

fn handle_web_process_terminated(app: &AppHandle, reason: webkit2gtk::WebProcessTerminationReason) {
    let phase = app.state::<AppCore>().phase_now();
    let deliberate = matches!(phase, Phase::Destroying | Phase::Destroyed);
    let kind = classify_termination_reason(reason);
    let decision = {
        let mut guard = RESET_TRACKER.lock().expect("reset tracker lock");
        let tracker = guard.get_or_insert_with(ResetLoopTracker::new);
        tracker.record(monotonic_ms(), kind, deliberate)
    };
    match decision {
        ResetDecision::Ignore => {
            log::info!("ignoring web process termination (reason={reason:?}, phase={phase:?})");
        }
        ResetDecision::Rebuild(count) => {
            if RECOVERY_OPEN.load(Ordering::SeqCst) {
                return;
            }
            log::error!(
                "the web process ended (reason {reason:?}, recent {count}/{}), rebuilding the window",
                linux_render::RESET_LOOP_LIMIT
            );
            crate::windowing::rebuild_after_process_failure(app);
        }
        ResetDecision::StopAndRecover {
            recent_count,
            window_secs,
        } => {
            if RECOVERY_OPEN.swap(true, Ordering::SeqCst) {
                return;
            }
            let summary = linux_render_summary();
            let already_safe = linux_safe_mode_active();
            log::error!(
                "web process reset loop detected ({recent_count} resets in {window_secs}s, reason={reason:?}, {summary}); stopping auto-rebuild and opening recovery dialog"
            );
            let core = app.state::<AppCore>();
            core.clear_destroy_allowed();
            core.summon_pending.store(false, Ordering::SeqCst);
            core.rebuild_pending.store(false, Ordering::SeqCst);
            crate::downloads::window_destroyed();
            core.set_phase(Phase::Destroyed);
            if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
                let _ = window.destroy();
            }

            let detail = if already_safe {
                format!(
                    "The WebKitGTK web process ended {recent_count} times within {window_secs} seconds ({reason:?}), even with Linux Safe Mode active.\n\n\
                     Active renderer: {summary}\n\n\
                     Auto-reload has been stopped so Rusty Muse does not loop. Save the support log and include your GPU, driver, desktop and session details."
                )
            } else if std::env::var_os(linux_render::GDK_BACKEND)
                .is_some_and(|v| !v.is_empty())
            {
                format!(
                    "The WebKitGTK web process ended {recent_count} times within {window_secs} seconds ({reason:?}).\n\n\
                     Active renderer: {summary}\n\n\
                     Auto-reload has been stopped so Rusty Muse does not loop. Choose Relaunch in Safe Mode to switch to software rendering (keeps your existing GDK_BACKEND override and sign-in profile), or launch with --safe-mode."
                )
            } else {
                format!(
                    "The WebKitGTK web process ended {recent_count} times within {window_secs} seconds ({reason:?}).\n\n\
                     Active renderer: {summary}\n\n\
                     Auto-reload has been stopped so Rusty Muse does not loop. Choose Relaunch in Safe Mode to switch to software rendering and XWayland fallback (keeps your sign-in profile), or launch with --safe-mode."
                )
            };
            let recovery_app = app.clone();
            std::thread::spawn(move || loop {
                match crate::dialogs::ask_linux_recovery(&detail, already_safe) {
                    crate::dialogs::LinuxRecoveryChoice::RelaunchSafeMode => {
                        RECOVERY_OPEN.store(false, Ordering::SeqCst);
                        relaunch_in_safe_mode(&recovery_app);
                        break;
                    }
                    crate::dialogs::LinuxRecoveryChoice::Retry => {
                        reset_loop_tracker();
                        RECOVERY_OPEN.store(false, Ordering::SeqCst);
                        let summon_app = recovery_app.clone();
                        let _ = recovery_app
                            .run_on_main_thread(move || crate::windowing::summon(&summon_app));
                        break;
                    }
                    crate::dialogs::LinuxRecoveryChoice::SaveLog => {
                        crate::report::save_support_log(&recovery_app);
                    }
                    crate::dialogs::LinuxRecoveryChoice::Quit => {
                        RECOVERY_OPEN.store(false, Ordering::SeqCst);
                        let quit_app = recovery_app.clone();
                        let _ = recovery_app
                            .run_on_main_thread(move || crate::windowing::quit(&quit_app));
                        break;
                    }
                }
            });
        }
    }
}

/// Shows, unminimizes, and focuses the window on Linux.
pub fn raise_window_foreground(window: &WebviewWindow) {
    if let Err(error) = window.unminimize() {
        log::warn!("could not unminimize the window: {error}");
    }
    if let Err(error) = window.show() {
        log::warn!("could not show the window: {error}");
    }
    if let Err(error) = window.set_focus() {
        log::warn!("could not focus the window: {error}");
    }
}

/// Walks the widget tree for the WebView widget.
fn find_webview<C: IsA<gtk::Container>>(container: &C) -> Option<webkit2gtk::WebView> {
    for child in container.children() {
        if let Ok(webview) = child.clone().downcast::<webkit2gtk::WebView>() {
            return Some(webview);
        }
        if let Ok(inner) = child.clone().downcast::<gtk::Container>() {
            if let Some(found) = find_webview(&inner) {
                return Some(found);
            }
        }
    }
    None
}

/// WebKitGTK permission categories mapped for pure unit testing (F-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPermissionKind {
    UserMedia,
    DeviceInfo,
    Notification,
    Other,
}

/// Parity with Windows (`permissions.rs`): microphone/camera (`UserMedia`),
/// device enumeration (`DeviceInfo`), and notifications are allowed ONLY on
/// `https` `muse.ai` hosts. Everything else, including partner sign-in hosts
/// and plaintext `http://`, is explicitly denied.
pub fn decide_permission(kind: LinuxPermissionKind, url: Option<&Url>) -> bool {
    let Some(url) = url else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if !crate::navigation::is_muse_host(host) {
        return false;
    }
    matches!(
        kind,
        LinuxPermissionKind::UserMedia
            | LinuxPermissionKind::DeviceInfo
            | LinuxPermissionKind::Notification
    )
}

fn attach_signals(
    gtk_window: &gtk::ApplicationWindow,
    webview: &webkit2gtk::WebView,
    app: &AppHandle,
) {
    let display_type = gtk_window.display().type_().name();
    let win_alloc = gtk_window.allocation();
    let web_alloc = webview.allocation();
    log::info!(
        "webview signals attached (gdk={display_type}, scale={}, window={}x{}, webview={}x{}, {})",
        gtk_window.scale_factor(),
        win_alloc.width(),
        win_alloc.height(),
        web_alloc.width(),
        web_alloc.height(),
        linux_render_summary()
    );
    // F-06 & Safe Mode: honor `gpu_acceleration: false` or software/safe mode
    // directly in WebKitGTK settings as well as pre-GTK environment variables.
    if !app.state::<AppCore>().config_snapshot().gpu_acceleration || software_rendering_active() {
        if let Some(settings) = webkit2gtk::WebViewExt::settings(webview) {
            settings
                .set_hardware_acceleration_policy(webkit2gtk::HardwareAccelerationPolicy::Never);
            log::info!("WebKitGTK hardware acceleration policy set to Never");
        } else {
            log::warn!("could not read WebKitGTK settings to disable hardware acceleration");
        }
    }

    apply_webview_fill_properties(webview);

    // Sync WebView allocation once the window maps, and keep it synchronized
    // across resizes and fractional/integer scale-factor changes.
    let initial_win = gtk_window.clone();
    let initial_wv = webview.clone();
    gtk::glib::idle_add_local_once(move || {
        sync_webview_allocation(&initial_win, &initial_wv, false);
    });

    let resize_pending = Rc::new(Cell::new(false));
    let resize_wv = webview.clone();
    gtk_window.connect_size_allocate(move |win, _| {
        if resize_pending.replace(true) {
            return;
        }
        let pending = resize_pending.clone();
        let win = win.clone();
        let wv = resize_wv.clone();
        gtk::glib::idle_add_local_once(move || {
            pending.set(false);
            sync_webview_allocation(&win, &wv, false);
        });
    });

    let scale_pending = Arc::new(AtomicBool::new(false));
    let scale_app = app.clone();
    gtk_window.connect_notify(Some("scale-factor"), move |_win, _| {
        if scale_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let pending = scale_pending.clone();
        let app_handle = scale_app.clone();
        gtk::glib::MainContext::default().invoke(move || {
            pending.store(false, Ordering::SeqCst);
            sync_webview_layout(&app_handle);
        });
    });

    // WebKitGTK reports a killed or crashed web process; bounded by
    // ResetLoopTracker so a broken renderer stops looping and opens recovery UI.
    let crash_app = app.clone();
    let reported = Rc::new(Cell::new(false));
    webview.connect_web_process_terminated(move |_webview, reason| {
        if reported.replace(true) {
            return;
        }
        let app = crash_app.clone();
        gtk::glib::MainContext::default().invoke(move || {
            handle_web_process_terminated(&app, reason);
        });
    });

    // Last page tracking for the crash rebuild. WebKitGTK updates the uri
    // property on every committed navigation and on history changes inside the
    // single page app, so the page the Windows source-changed hook records is
    // recorded here too. Only muse hosts are kept, as in the shared recorder.
    let uri_app = app.clone();
    webview.connect_notify(Some("uri"), move |webview, _| {
        let Some(url) = webview.uri().and_then(|uri| Url::parse(uri.as_str()).ok()) else {
            return;
        };
        if !url.host_str().is_some_and(crate::navigation::is_muse_host) {
            return;
        }
        uri_app.state::<AppCore>().record_muse_url(&url);
    });

    // Microphone/camera (`UserMediaPermissionRequest`), device info, and
    // notifications for https muse hosts only; everything else denied (F-01).
    webview.connect_permission_request(|webview, request| {
        let url = webview.uri().and_then(|uri| Url::parse(uri.as_str()).ok());
        let kind = if request.is::<webkit2gtk::UserMediaPermissionRequest>() {
            LinuxPermissionKind::UserMedia
        } else if request.is::<webkit2gtk::DeviceInfoPermissionRequest>() {
            LinuxPermissionKind::DeviceInfo
        } else if request.is::<webkit2gtk::NotificationPermissionRequest>() {
            LinuxPermissionKind::Notification
        } else {
            LinuxPermissionKind::Other
        };
        let allowed = decide_permission(kind, url.as_ref());
        let origin = url
            .as_ref()
            .map(crate::navigation::origin_label)
            .unwrap_or_else(|| "none".to_string());
        if allowed {
            log::info!("permission request kind={kind:?} origin={origin} answered allow");
            request.allow();
        } else {
            log::info!("permission request kind={kind:?} origin={origin} answered deny");
            request.deny();
        }
        true
    });
}

/// Screenshot to the clipboard. X11: the GTK way of reading the screen returns
/// the whole virtual desktop. Wayland: a client cannot read the screen, so
/// this fails with a clear message instead of a silent empty capture. The
/// limit is documented in the README and TESTING-LINUX.md.
pub fn capture_screenshot_to_clipboard() -> Result<(), String> {
    on_main(|| {
        let Some(root) = gtk::gdk::Display::default()
            .and_then(|display| display.default_screen().root_window())
        else {
            return Err("no display is available to capture".to_string());
        };
        use gtk::gdk::prelude::WindowExtManual;
        let (_x, _y, width, height) = root.geometry();
        let pixbuf = root.pixbuf(0, 0, width, height);
        let Some(pixbuf) = pixbuf else {
            return Err(
                "the display does not let an app read the screen (Wayland sessions do not). Use your desktop's own screenshot tool"
                    .to_string(),
            );
        };
        let clipboard = gtk::Clipboard::get(&gtk::gdk::Atom::intern("CLIPBOARD"));
        clipboard.set_image(&pixbuf);
        clipboard.store();
        Ok(())
    })
    .unwrap_or_else(|| Err("the display was not reachable for the capture".to_string()))
}

/// Copies UTF-8 text to the desktop clipboard on the GTK main loop.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let owned = text.to_string();
    on_main(move || {
        let clipboard = gtk::Clipboard::get(&gtk::gdk::Atom::intern("CLIPBOARD"));
        clipboard.set_text(&owned);
        clipboard.store();
        Ok(())
    })
    .unwrap_or_else(|| Err("the display was not reachable for the clipboard".to_string()))
}

/// The download finished report on Linux: always sends a desktop notification
/// (matching Windows and TESTING-LINUX.md), and when the tray toggle is on,
/// opens the shared download-complete dialog without spawning an extra thread
/// wrapper (F-07).
fn report_download_done(app: &AppHandle, name: &str) {
    crate::notify::toast(app, "Download complete", name);
    let Some(core) = app.try_state::<AppCore>() else {
        return;
    };
    if !core.config_snapshot().download_complete_dialog {
        return;
    }
    let name = name.to_string();
    crate::webview_hooks::open_downloads_folder_after_dialog(app, &name);
}

/// Native GTK3 folder picker for Rusty Options scoped folder grants.
pub fn pick_folder() -> Option<PathBuf> {
    let _modal = crate::own_ui::dialog_guard();
    on_main(|| {
        let dialog = gtk::FileChooserDialog::with_buttons(
            Some("Select folder for Rusty Muse"),
            None::<&gtk::Window>,
            gtk::FileChooserAction::SelectFolder,
            &[
                ("Cancel", gtk::ResponseType::Cancel),
                ("Select", gtk::ResponseType::Accept),
            ],
        );
        let response = dialog.run();
        let chosen = if response == gtk::ResponseType::Accept {
            dialog.filename()
        } else {
            None
        };
        dialog.hide();
        unsafe {
            dialog.destroy();
        }
        chosen
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Url {
        Url::parse(raw).expect("test URL")
    }

    #[test]
    fn a_download_uses_the_suggested_name_when_the_url_has_none() {
        let destination = PathBuf::from("/home/user/Downloads/Holiday clip.mp4");
        assert_eq!(
            download_save_name(&destination, &parse("https://muse.ai/blob/9f3a2c")),
            "Holiday clip.mp4"
        );
    }

    #[test]
    fn a_download_falls_back_from_the_placeholder_to_the_url_name_then_download() {
        let destination = PathBuf::from("/home/user/Downloads/download");
        assert_eq!(
            download_save_name(&destination, &parse("https://muse.ai/files/report.pdf")),
            "report.pdf"
        );
        assert_eq!(
            download_save_name(&destination, &parse("https://muse.ai/blob/9f3a2c")),
            "9f3a2c"
        );
        assert_eq!(
            download_save_name(&destination, &parse("https://muse.ai/")),
            "download"
        );
    }

    #[test]
    fn a_suggested_name_is_cleaned_before_use() {
        let destination = PathBuf::from("/home/user/Downloads/a:b*c?.txt");
        assert_eq!(
            download_save_name(&destination, &parse("https://muse.ai/blob/9f3a2c")),
            "abc.txt"
        );
    }

    #[test]
    fn a_download_log_names_only_the_origin_and_the_file_name() {
        let origin = download_origin(&parse(
            "https://muse.ai/blob/9f3a2c/clip.mp4?token=secret&sig=abc",
        ));
        assert_eq!(origin, "https://muse.ai");
        assert!(!origin.contains("secret"));
        assert!(!origin.contains("9f3a2c"));
        assert_eq!(download_origin(&parse("data:text/plain,hello")), "data");
    }

    #[test]
    fn linux_permissions_grant_media_and_notifications_on_https_muse_only() {
        let muse = parse("https://muse.ai/chat");
        let sub_muse = parse("https://app.muse.ai/voice");
        let http_muse = parse("http://muse.ai/chat");
        let partner = parse("https://www.facebook.com/dialog");

        for kind in [
            LinuxPermissionKind::UserMedia,
            LinuxPermissionKind::DeviceInfo,
            LinuxPermissionKind::Notification,
        ] {
            assert!(decide_permission(kind, Some(&muse)));
            assert!(decide_permission(kind, Some(&sub_muse)));
            assert!(!decide_permission(kind, Some(&http_muse)));
            assert!(!decide_permission(kind, Some(&partner)));
            assert!(!decide_permission(kind, None));
        }
        assert!(!decide_permission(LinuxPermissionKind::Other, Some(&muse)));
    }

    #[test]
    fn linux_tray_requires_both_build_and_watcher() {
        assert!(linux_tray_usable(true, true));
        assert!(!linux_tray_usable(true, false));
        assert!(!linux_tray_usable(false, true));
        assert!(!linux_tray_usable(false, false));
    }

    #[test]
    fn linux_zoom_keys_reject_alt_altgr_super_and_meta() {
        assert_eq!(
            linux_zoom_command("equal", true, false, false, false),
            Some(crate::zoom::KeyCommand::In)
        );
        assert_eq!(
            linux_zoom_command("minus", true, false, false, false),
            Some(crate::zoom::KeyCommand::Out)
        );
        assert_eq!(
            linux_zoom_command("0", true, false, false, false),
            Some(crate::zoom::KeyCommand::Reset)
        );
        assert_eq!(
            linux_zoom_command("KP_Add", true, false, false, false),
            Some(crate::zoom::KeyCommand::In)
        );
        assert_eq!(linux_zoom_command("equal", true, true, false, false), None);
        assert_eq!(linux_zoom_command("equal", true, false, true, false), None);
        assert_eq!(linux_zoom_command("0", true, false, false, true), None);
        assert_eq!(
            linux_zoom_command("equal", false, false, false, false),
            None
        );
    }

    #[test]
    fn tracked_download_is_released_when_path_is_missing() {
        clear_download_tracking();
        let url = parse("https://muse.ai/blob/cancel-test");
        let target = PathBuf::from("/tmp/cancel-test.mp4");
        record_linux_download(&url, &target);
        assert_eq!(take_linux_download(&url, None), Some(target));
        assert_eq!(take_linux_download(&url, None), None);
    }

    #[test]
    fn parallel_same_url_downloads_release_matching_target_without_dropping_other() {
        clear_download_tracking();
        let url = parse("https://muse.ai/blob/same-url");
        let p1 = PathBuf::from("/tmp/first.bin");
        let p2 = PathBuf::from("/tmp/second.bin");
        record_linux_download(&url, &p1);
        record_linux_download(&url, &p2);
        assert_eq!(take_linux_download(&url, Some(&p2)), Some(p2));
        assert_eq!(take_linux_download(&url, Some(&p1)), Some(p1));
        assert_eq!(take_linux_download(&url, None), None);
    }
}
