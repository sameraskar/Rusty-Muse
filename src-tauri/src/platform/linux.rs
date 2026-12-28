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

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use gtk::glib::object::{Cast, IsA, ObjectExt};
use gtk::prelude::*;
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Manager, Url, WebviewWindow, WebviewWindowBuilder};
use webkit2gtk::{PermissionRequestExt, SettingsExt, WebViewExt};

use crate::state::AppCore;

/// The two environment switches the Wayland NVIDIA workaround may add. The
/// other two variables in the tester's workaround,
/// `WEBKIT_DISABLE_COMPOSITING_MODE` and `GDK_BACKEND`, are never set by the
/// app: the first is a heavier fallback, and the second would force X11 and
/// lose native Wayland where it already works.
const NV_DISABLE_EXPLICIT_SYNC: &str = "__NV_DISABLE_EXPLICIT_SYNC";
const WEBKIT_DISABLE_DMABUF_RENDERER: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
const APPLIED_VARIABLES: [&str; 2] = [NV_DISABLE_EXPLICIT_SYNC, WEBKIT_DISABLE_DMABUF_RENDERER];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Session {
    Wayland,
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WorkaroundPlan {
    variables: Vec<&'static str>,
}

/// Decides which switches the workaround adds. Only a Wayland session with the
/// proprietary NVIDIA driver gets anything, and a variable that is already set
/// is left exactly as the user set it.
fn plan(session: Session, nvidia: bool, user_set: impl Fn(&str) -> bool) -> WorkaroundPlan {
    if session != Session::Wayland || !nvidia {
        return WorkaroundPlan::default();
    }
    let variables = APPLIED_VARIABLES
        .into_iter()
        .filter(|name| !user_set(name))
        .collect();
    WorkaroundPlan { variables }
}

/// The desktop session type. `GDK_BACKEND` wins when the user explicitly
/// forces a backend (so `GDK_BACKEND=x11` on a Wayland desktop is treated as
/// non-Wayland). Otherwise `XDG_SESSION_TYPE` is the documented answer; only
/// when it is unset or empty does a non-empty `WAYLAND_DISPLAY` stand in.
fn detect_session(
    session_type: Option<&str>,
    wayland_display: Option<&str>,
    gdk_backend: Option<&str>,
) -> Session {
    if let Some(backend) = gdk_backend.map(str::trim).filter(|value| !value.is_empty()) {
        let first = backend.split(',').next().map(str::trim).unwrap_or_default();
        return if first.eq_ignore_ascii_case("wayland") {
            Session::Wayland
        } else {
            Session::Other
        };
    }
    if let Some(value) = session_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return if value.eq_ignore_ascii_case("wayland") {
            Session::Wayland
        } else {
            Session::Other
        };
    }
    if wayland_display.is_some_and(|value| !value.trim().is_empty()) {
        Session::Wayland
    } else {
        Session::Other
    }
}

/// True when the active GTK session is Wayland (honoring `GDK_BACKEND`).
pub fn is_wayland_session() -> bool {
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let gdk_backend = std::env::var("GDK_BACKEND").ok();
    detect_session(
        session_type.as_deref(),
        wayland_display.as_deref(),
        gdk_backend.as_deref(),
    ) == Session::Wayland
}

/// Proprietary NVIDIA driver detection: the driver's proc entry or its loaded
/// kernel module. The paths are parameters so tests can point at a temporary
/// folder without the hardware.
fn nvidia_driver_present(proc_version: &Path, sys_module: &Path) -> bool {
    proc_version.exists() || sys_module.exists()
}

/// On a Wayland session with the proprietary NVIDIA driver WebKitGTK can open
/// a blank white window or hang. The two switches applied here are the
/// WebKitGTK and NVIDIA settings for that combination: they keep the DMA-BUF
/// renderer and explicit sync out of the failing path. Nothing is set on X11,
/// on Wayland with another driver, or for a variable the user already set, so
/// working desktops keep their normal rendering. Called once at startup before
/// Tauri and GTK start.
pub fn apply_wayland_gpu_workaround() {
    let session = if is_wayland_session() {
        Session::Wayland
    } else {
        Session::Other
    };
    let nvidia = nvidia_driver_present(
        Path::new("/proc/driver/nvidia/version"),
        Path::new("/sys/module/nvidia"),
    );
    let planned = plan(session, nvidia, |name| std::env::var_os(name).is_some());
    if planned.variables.is_empty() {
        return;
    }
    for name in &planned.variables {
        std::env::set_var(name, "1");
    }
    log::info!(
        "Wayland NVIDIA workaround applied: {}",
        planned.variables.join(", ")
    );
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

/// Finds the WebView widget under the GTK window and attaches the crash and
/// permission signals. Fails soft: without the widget the shell logs and loses
/// only the extra behaviour, never the page.
fn attach_webview_signals(window: &WebviewWindow, app: &AppHandle) {
    let gtk_window = match window.gtk_window() {
        Ok(gtk_window) => gtk_window,
        Err(error) => {
            log::warn!("no gtk window for the webview signals: {error}");
            return;
        }
    };
    let app = app.clone();
    // The webview widget may still be building when the window appears, so the
    // lookup retries on the main loop a few times.
    let mut tries = 0;
    gtk::glib::timeout_add_local(Duration::from_millis(100), move || {
        tries += 1;
        if let Some(webview) = find_webview(&gtk_window) {
            attach_signals(&webview, &app);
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

fn attach_signals(webview: &webkit2gtk::WebView, app: &AppHandle) {
    log::info!("webview signals attached");
    // F-06: honor `gpu_acceleration: false` in WebKitGTK itself, not just by
    // switching profile directories.
    if !app.state::<AppCore>().config_snapshot().gpu_acceleration {
        if let Some(settings) = webkit2gtk::WebViewExt::settings(webview) {
            settings
                .set_hardware_acceleration_policy(webkit2gtk::HardwareAccelerationPolicy::Never);
            log::info!("WebKitGTK hardware acceleration disabled via config");
        } else {
            log::warn!("could not read WebKitGTK settings to disable hardware acceleration");
        }
    }

    // WebKitGTK reports a killed or crashed web process separately; the same
    // rebuild the Windows crash path runs puts the last muse.ai page back.
    let crash_app = app.clone();
    webview.connect_web_process_terminated(move |_webview, reason| {
        log::error!("the web process ended (reason {reason:?}), rebuilding the window");
        let app = crash_app.clone();
        gtk::glib::MainContext::default().invoke(move || {
            crate::windowing::rebuild_after_process_failure(&app);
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
    fn wayland_with_nvidia_applies_both_switches_and_nothing_heavier() {
        let planned = plan(Session::Wayland, true, |_| false);
        assert_eq!(
            planned.variables,
            vec![NV_DISABLE_EXPLICIT_SYNC, WEBKIT_DISABLE_DMABUF_RENDERER]
        );
        assert!(!planned
            .variables
            .contains(&"WEBKIT_DISABLE_COMPOSITING_MODE"));
        assert!(!planned.variables.contains(&"GDK_BACKEND"));
    }

    #[test]
    fn wayland_without_nvidia_applies_nothing() {
        let planned = plan(Session::Wayland, false, |_| false);
        assert!(planned.variables.is_empty());
    }

    #[test]
    fn x11_with_nvidia_applies_nothing() {
        let planned = plan(Session::Other, true, |_| false);
        assert!(planned.variables.is_empty());
    }

    #[test]
    fn a_variable_the_user_already_set_is_respected() {
        for present in [
            NV_DISABLE_EXPLICIT_SYNC,
            WEBKIT_DISABLE_DMABUF_RENDERER,
            "WEBKIT_DISABLE_COMPOSITING_MODE",
            "GDK_BACKEND",
        ] {
            let planned = plan(Session::Wayland, true, |name| name == present);
            assert!(!planned.variables.contains(&present));
            for expected in APPLIED_VARIABLES {
                if expected != present {
                    assert!(planned.variables.contains(&expected));
                }
            }
            assert!(!planned
                .variables
                .contains(&"WEBKIT_DISABLE_COMPOSITING_MODE"));
            assert!(!planned.variables.contains(&"GDK_BACKEND"));
        }
    }

    #[test]
    fn the_session_is_wayland_only_when_the_desktop_says_so() {
        assert_eq!(
            detect_session(Some("wayland"), None, None),
            Session::Wayland
        );
        assert_eq!(
            detect_session(Some(" Wayland "), None, None),
            Session::Wayland
        );
        assert_eq!(
            detect_session(Some("x11"), Some("wayland-0"), None),
            Session::Other
        );
        assert_eq!(
            detect_session(Some(""), Some("wayland-0"), None),
            Session::Wayland
        );
        assert_eq!(
            detect_session(None, Some("wayland-0"), None),
            Session::Wayland
        );
        assert_eq!(detect_session(None, Some("  "), None), Session::Other);
        assert_eq!(detect_session(None, None, None), Session::Other);
        // F-10: explicit GDK_BACKEND overrides desktop session detection.
        assert_eq!(
            detect_session(Some("wayland"), Some("wayland-0"), Some("x11")),
            Session::Other
        );
        assert_eq!(
            detect_session(Some("wayland"), Some("wayland-0"), Some("x11,wayland")),
            Session::Other
        );
        assert_eq!(
            detect_session(Some("x11"), None, Some("wayland")),
            Session::Wayland
        );
        assert_eq!(
            detect_session(Some("wayland"), Some("wayland-0"), Some("wayland,x11")),
            Session::Wayland
        );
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

    #[test]
    fn nvidia_is_detected_from_proc_or_the_loaded_module() {
        let base =
            std::env::temp_dir().join(format!("rusty-muse-nvidia-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let proc_version = base.join("proc/driver/nvidia/version");
        let sys_module = base.join("sys/module/nvidia");
        assert!(!nvidia_driver_present(&proc_version, &sys_module));

        std::fs::create_dir_all(&sys_module).expect("temp sys module dir");
        assert!(nvidia_driver_present(&proc_version, &sys_module));
        std::fs::remove_dir_all(&sys_module).expect("remove temp sys module dir");
        assert!(!nvidia_driver_present(&proc_version, &sys_module));

        let proc_parent = proc_version.parent().expect("proc parent");
        std::fs::create_dir_all(proc_parent).expect("temp proc dir");
        std::fs::write(&proc_version, "test").expect("temp proc version file");
        assert!(nvidia_driver_present(&proc_version, &sys_module));

        std::fs::remove_dir_all(&base).expect("remove temp base dir");
    }
}
