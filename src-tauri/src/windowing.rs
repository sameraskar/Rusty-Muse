use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use tauri::{
    AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder, Window, WindowEvent,
};

use crate::config::{self, Config};
#[cfg(windows)]
use crate::permissions;
use crate::state::{
    rebuild_target, Action, AppCore, Event, Paths, Phase, RebuildTarget, AUTOSTART_ARG, START_URL,
    WINDOW_LABEL,
};
use crate::{downloads, hotkeys, logging, navigation, notify, tray, zoom};

/// Wry's own default string. Any argument string replaces it, so it is repeated
/// here whenever a switch of our own is needed.
#[cfg(windows)]
const WRYS_DEFAULT_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// Set once the threshold has been held back by a running download, so that line
/// appears once per hidden period instead of every fifteen seconds (N8).
static HOLD_LOGGED: AtomicBool = AtomicBool::new(false);

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let local = app.path().app_local_data_dir()?;
    std::fs::create_dir_all(&local)?;
    // Windows keeps the logs beside the profile in the local data folder.
    // Linux puts them under the XDG config directory (logging::default_log_dir
    // names the same folder main() already logged into).
    #[cfg(windows)]
    let log_dir = local.join("logs");
    #[cfg(target_os = "linux")]
    let log_dir = logging::default_log_dir();
    std::fs::create_dir_all(&log_dir)?;
    // main() has already pointed the logger at the per-user log directory. Init
    // again now that the folder certainly exists; the same folder is used, so
    // the start up lines and the setup lines are one file.
    logging::init(&log_dir);

    // Windows keeps config.json beside the WebView2 profiles. Linux keeps it in
    // the XDG config directory (usually ~/.config/com.samer.musewrapper).
    #[cfg(windows)]
    let config_file = local.join("config.json");
    #[cfg(target_os = "linux")]
    let config_file = {
        let config_dir = app.path().app_config_dir()?;
        std::fs::create_dir_all(&config_dir)?;
        config_dir.join("config.json")
    };
    #[cfg(windows)]
    let profile_gpu_on = local.join("webview2");
    #[cfg(windows)]
    let profile_gpu_off = local.join("webview2-gpu-off");
    #[cfg(target_os = "linux")]
    let profile_gpu_on = local.join("webkit-profile");
    #[cfg(target_os = "linux")]
    let profile_gpu_off = local.join("webkit-profile-gpu-off");

    let mut app_dirs = vec![
        profile_gpu_on.clone(),
        profile_gpu_off.clone(),
        local.join("tunnel"),
        log_dir.clone(),
    ];
    if let Some(cfg_dir) = config_file.parent() {
        app_dirs.push(cfg_dir.to_path_buf());
    }
    crate::file_bridge::set_app_dirs(app_dirs);
    crate::computer_use::set_app_handle(app.clone());

    let mut config = config::load(&config_file);
    let mut needs_save = !config_file.exists();
    if let Some(cfg_dir) = config_file.parent() {
        let (dropped, resave) =
            crate::secret_store::migrate_and_hydrate_trusted_chats(cfg_dir, &mut config);
        if dropped > 0 {
            log::warn!("dropped {dropped} unreadable or revoked trusted chat token(s) at startup");
            crate::audit::record(
                "computer_use",
                "drop_trusted_chats",
                "allowed",
                &format!("{dropped} token(s)"),
                "secret missing or unreadable",
            );
            needs_save = true;
        }
        if resave {
            needs_save = true;
        }
    }
    if needs_save {
        if let Err(error) = config::save(&config_file, &config) {
            log::warn!("could not write the config: {error}");
        }
    }

    let gpu_profile = profile_gpu_off.clone();
    if !config.gpu_acceleration {
        log::info!(
            "gpu acceleration off, separate profile at {}",
            gpu_profile.display()
        );
        if needs_gpu_sign_in_notice(config.gpu_acceleration, gpu_profile.exists()) {
            notify::toast(
                app,
                "Rusty Muse: GPU acceleration is off",
                "This mode keeps its own profile, so sign in to muse.ai once here.",
            );
        }
    }

    let downloads_dir = app
        .path()
        .download_dir()
        .unwrap_or_else(|_| local.join("Downloads"));
    if let Err(error) = std::fs::create_dir_all(&downloads_dir) {
        log::warn!("could not create the downloads folder: {error}");
    }

    let started_by_windows = std::env::args().any(|argument| argument == AUTOSTART_ARG);

    let core = AppCore {
        paths: Paths {
            profile_gpu_on,
            profile_gpu_off,
            config_file,
        },
        downloads_dir,
        config: Mutex::new(config.clone()),
        phase: Mutex::new(if started_by_windows {
            Phase::Destroyed
        } else {
            Phase::Visible
        }),
        hidden_since: Mutex::new(None),
        destroy_allowed: std::sync::atomic::AtomicBool::new(false),
        destroy_closing: std::sync::atomic::AtomicBool::new(false),
        crash_rebuilding: std::sync::atomic::AtomicBool::new(false),
        summon_pending: std::sync::atomic::AtomicBool::new(false),
        rebuild_target: Mutex::new(None),
        rebuild_pending: std::sync::atomic::AtomicBool::new(false),
    };
    app.manage(core);

    let registered = hotkeys::register(app);
    app.manage(registered);
    // Linux desktops do not all have a tray protocol. A refused tray icon, or
    // an AppIndicator build with no StatusNotifierWatcher on D-Bus (stock
    // GNOME without the extension), disables tray hiding so closing quits
    // instead of stranding the window (F-02). Windows still stops setup on a
    // tray failure.
    #[cfg(target_os = "linux")]
    match tray::build(app) {
        Ok(()) => {
            let watcher_present = crate::platform::status_notifier_watcher_present();
            if !crate::platform::linux_tray_usable(true, watcher_present) {
                crate::platform::set_tray_available(false);
                log::warn!(
                    "no StatusNotifierWatcher detected on D-Bus; closing the window will quit Rusty Muse"
                );
            }
        }
        Err(error) => {
            crate::platform::set_tray_available(false);
            log::warn!(
                "the desktop did not accept a tray icon: {error}; closing the window will quit Rusty Muse"
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    tray::build(app)?;

    // After the tray exists: the tick in the menu is set here from what Windows
    // really has, and before the tray is built the write is silently dropped
    // (N4).
    sync_autostart(app, &config);
    // Without a tray there is nowhere to wait: an automatic start opens the
    // window instead of staying hidden where nothing could summon it.
    let started_hidden = started_by_windows && crate::platform::tray_available();
    if started_hidden {
        log::info!("started by Windows, staying in the tray until summoned");
    } else {
        if started_by_windows {
            log::info!("no tray icon, so the window opens instead of waiting in the tray");
            app.state::<AppCore>().set_phase(Phase::Visible);
        }
        if let Err(error) = create_window(app) {
            log::error!("could not create the window: {error}");
        }
    }

    let window_alive = app.get_webview_window(WINDOW_LABEL).is_some();
    crate::icon_anim::start(
        app.clone(),
        config.icon_animation_enabled,
        window_alive,
        crate::platform::tray_available(),
    );

    start_threshold_watch(app.clone());
    // A crash or an installer can leave our cloudflared running; end it before
    // the bridge (and maybe a new tunnel) starts (A-11, Req 6.8).
    // `tauri-plugin-single-instance` is registered first in `main.rs`, so a
    // second launch exits during plugin init before `setup` reaches this call
    // and cannot collide with an active download's `.part` file (P-08).
    crate::tunnel::cleanup_stale(&crate::tunnel::tunnel_dir(app));
    // Start the MCP bridge (and auto-restart an enabled tunnel with a fresh
    // rotated URL and bearer token) before showing any one-time post-update
    // reconnect popup (A16-01).
    crate::mcp_server::reconcile(app);
    crate::reconnect_ui::show_on_startup(app);
    Ok(())
}

/// The GPU-off mode keeps its own WebView2 profile, so the first start in that
/// mode begins signed out. That is worth one toast, once.
pub fn needs_gpu_sign_in_notice(gpu_acceleration: bool, profile_exists: bool) -> bool {
    !gpu_acceleration && !profile_exists
}

fn sync_autostart(app: &AppHandle, config: &Config) {
    use tauri_plugin_autostart::ManagerExt;
    match app.autolaunch().is_enabled() {
        Ok(enabled) if enabled == config.start_with_windows => {}
        Ok(enabled) => {
            let result = if config.start_with_windows {
                app.autolaunch().enable()
            } else {
                app.autolaunch().disable()
            };
            match result {
                Ok(()) => log::info!(
                    "start with windows aligned to the config: {} (was {enabled})",
                    config.start_with_windows
                ),
                Err(error) => log::warn!(
                    "could not align start with windows to {}: {error}",
                    config.start_with_windows
                ),
            }
        }
        Err(error) => log::warn!("could not read the autostart state: {error}"),
    }
    // Whatever happened above, the menu shows what Windows actually has. A
    // failed enable must not leave a tick on an entry that does not exist
    // (B13).
    if let Ok(actual) = app.autolaunch().is_enabled() {
        crate::tray::sync_start_with_windows(app, actual);
    }
}

pub fn create_window(app: &AppHandle) -> tauri::Result<()> {
    create_window_in(app, RebuildTarget::Visible)
}

/// Builds the window and leaves it in the state the caller asks for. A normal
/// start and a summon show it; a rebuild restores what the window was before it
/// was lost, so a window the user had hidden does not appear (N2).
pub fn create_window_in(app: &AppHandle, target: RebuildTarget) -> tauri::Result<()> {
    let created_at = std::time::Instant::now();
    if app.get_webview_window(WINDOW_LABEL).is_some() {
        log::warn!("a window already exists, not creating a second one");
        return Ok(());
    }
    let core = app.state::<AppCore>();
    core.destroy_allowed.store(false, Ordering::SeqCst);
    let (config, data_directory, downloads_dir) = {
        let config = core.config_snapshot();
        let data_directory = if config.gpu_acceleration {
            core.paths.profile_gpu_on.clone()
        } else {
            core.paths.profile_gpu_off.clone()
        };
        (config, data_directory, core.downloads_dir.clone())
    };

    // No reachability probe before the window. A DNS lookup plus a TCP connect
    // ran on this thread and pushed the first paint back by seconds on a slow
    // network. The window is built straight away on the real URL and a failed
    // first load is swapped for the offline page by the navigation handler.
    //
    // N2: a rebuild goes back to the last muse.ai page the webview completed, so
    // a crash while tray resident does not lose the chat. Only completed muse.ai
    // loads are recorded, so a first start and a crash before any load honestly
    // land on the home page.
    let start = AppCore::last_muse_url()
        .and_then(|text| text.parse::<Url>().ok())
        .filter(crate::state::is_restorable_muse_url)
        .unwrap_or_else(|| START_URL.parse().expect("the start url is valid"));
    if start.as_str() == START_URL {
        log::info!("no recorded muse.ai page, starting at the home page");
    } else {
        log::info!(
            "starting on the last recorded page origin={}",
            navigation::origin_label(&start)
        );
    }
    let url = WebviewUrl::External(start);

    #[cfg(target_os = "linux")]
    let ((init_w, init_h), (min_w, min_h)) = linux_initial_window_size(app, &config.window);
    #[cfg(not(target_os = "linux"))]
    let ((init_w, init_h), (min_w, min_h)) = (
        (config.window.width, config.window.height),
        (config::MIN_WINDOW_WIDTH, config::MIN_WINDOW_HEIGHT),
    );

    let mut builder = WebviewWindowBuilder::new(app, WINDOW_LABEL, url)
        .title("Rusty Muse")
        .inner_size(init_w as f64, init_h as f64)
        .min_inner_size(min_w as f64, min_h as f64)
        .visible(false)
        .data_directory(data_directory)
        // The click forwarder is also set as the builder's initialization
        // script, so it runs on the very first document rather than only after
        // the WebView2 hook has installed it (B24). It is the same script, from
        // the same template, never a second one.
        .initialization_script(crate::webview_hooks::click_forward_script())
        // Tauri's own drag and drop handler has to be off for HTML5 file drops.
        .disable_drag_drop_handler()
        .on_navigation(move |url| {
            if navigation::is_allowed(url) || navigation::is_own_page(url) {
                return true;
            }
            // A blocked navigation is only a log line. Opening the target in the
            // default browser here let redirected navigations, subframes and ads
            // launch the browser without a click; real clicks reach the browser
            // through the click forwarder instead.
            log::info!("blocked navigation to {}", navigation::origin_label(url));
            false
        });

    #[cfg(windows)]
    if !config.gpu_acceleration {
        // Different browser arguments mean a different profile directory, which
        // is why the GPU off switch uses its own folder.
        builder =
            builder.additional_browser_args(&format!("--disable-gpu {WRYS_DEFAULT_BROWSER_ARGS}"));
    }

    // Linux: the permission ask (microphone for dictation) and the download and
    // process handlers are answered at the builder, before the webview exists.
    #[cfg(target_os = "linux")]
    {
        builder =
            crate::platform::add_webview_handlers(builder, app.clone(), downloads_dir.clone());
    }

    // N2: a rebuild that lands hidden or minimized must not take focus from
    // whatever the user is doing.
    if target != RebuildTarget::Visible {
        builder = builder.focused(false);
    }

    if let (Some(x), Some(y)) = (config.window.x, config.window.y) {
        if position_is_on_screen(x, y, app) {
            builder = builder.position(x as f64, y as f64);
        } else {
            log::info!("the saved window position is off screen, centering instead");
        }
    }
    if config.window.maximized {
        builder = builder.maximized(true);
    }

    let window = builder.build()?;
    log::info!("window built in {} ms", created_at.elapsed().as_millis());
    crate::icon_anim::on_window_created(&window, config.icon_animation_enabled);
    #[cfg(windows)]
    {
        permissions::install(&window);
        crate::platform::install_webview_hooks(&window, app, &downloads_dir);
        // Before the first paint: a window rebuilt after a destroy comes back
        // at the zoom the user last chose, not at 100 percent.
        crate::platform::install_zoom_keys(&window, app);
    }
    #[cfg(target_os = "linux")]
    crate::platform::after_window_built(&window, app);
    zoom::apply(app, config.zoom_factor, "window created");
    // The core exists by the time a window is built, and the phase has to match
    // the window that is really there: a window built during a rebuild is
    // created while the phase still says Destroying.
    let core = app.state::<AppCore>();
    match target {
        // A summon resumes before the window appears, so the page is not shown
        // frozen for the frame or two a resume takes (M3).
        RebuildTarget::Visible => {
            crate::platform::resume(&window);
            window.show()?;
            // P8, 1.1.5: a crash rebuild of a window that was on screen but not
            // focused comes back without taking focus. A summon clears this.
            if REBUILD_WITHOUT_FOCUS.swap(false, Ordering::SeqCst) {
                log::info!("rebuilt on screen without taking focus");
            } else {
                window.set_focus()?;
            }
            core.set_phase(Phase::Visible);
        }
        // Minimize before showing, so the restored window never flashes on screen
        // first, and suspend: a minimized shell is meant to be at the suspended
        // level (M3, B8).
        RebuildTarget::Minimized => {
            window.minimize()?;
            window.show()?;
            // P4, 1.1.5: the same first-load retry as a hidden rebuild.
            #[cfg(windows)]
            {
                crate::webview_hooks::arm_hidden_suspend();
                crate::webview_windows::suspend(&window);
            }
            core.set_phase(Phase::Minimized);
        }
        // The window has to be hidden before TrySuspend is requested, and the
        // hidden clock starts again from now, not from before the rebuild. The
        // first TrySuspend can land while the page is still loading, so the
        // navigation handler suspends again on the first completed load (M4).
        RebuildTarget::Hidden => {
            let _ = window.hide();
            #[cfg(windows)]
            {
                crate::webview_hooks::arm_hidden_suspend();
                crate::webview_windows::suspend(&window);
            }
            core.set_phase(Phase::HiddenSuspended);
            core.rearm_hidden();
        }
    }
    log::info!(
        "window created in {} ms, target {target:?}",
        created_at.elapsed().as_millis()
    );
    Ok(())
}

fn position_is_on_screen(x: i32, y: i32, app: &AppHandle) -> bool {
    let Ok(monitors) = app.available_monitors() else {
        return false;
    };
    // Saved positions are logical pixels, monitor rects are physical. Divide
    // each monitor's rect by its own scale factor before comparing, otherwise
    // every good position on a display above 100 percent scale is rejected and
    // the window gets centred (B20).
    let screens: Vec<(i32, i32, u32, u32)> = monitors
        .iter()
        .map(|monitor| {
            let scale = monitor.scale_factor();
            let position = monitor.position();
            let size = monitor.size();
            monitor_rect_in_logical(position.x, position.y, size.width, size.height, scale)
        })
        .collect();
    bounds_are_on_screen(x, y, &screens)
}

#[cfg(target_os = "linux")]
fn linux_initial_window_size(
    app: &AppHandle,
    window: &config::WindowState,
) -> ((u32, u32), (u32, u32)) {
    let default_pair = (
        (window.width, window.height),
        (config::MIN_WINDOW_WIDTH, config::MIN_WINDOW_HEIGHT),
    );
    if window.maximized {
        return default_pair;
    }
    let monitors = app.available_monitors().unwrap_or_default();
    let target = window
        .x
        .zip(window.y)
        .and_then(|(x, y)| {
            monitors.iter().find(|monitor| {
                let pos = monitor.position();
                let size = monitor.size();
                let rect = monitor_rect_in_logical(
                    pos.x,
                    pos.y,
                    size.width,
                    size.height,
                    monitor.scale_factor(),
                );
                bounds_are_on_screen(x, y, &[rect])
            })
        })
        .cloned()
        .or_else(|| app.primary_monitor().ok().flatten())
        .or_else(|| monitors.into_iter().next());
    let Some(monitor) = target else {
        return default_pair;
    };
    let pos = monitor.position();
    let size = monitor.size();
    let scale = monitor.scale_factor();
    let (_, _, mon_w, mon_h) =
        monitor_rect_in_logical(pos.x, pos.y, size.width, size.height, scale);
    let ((w, h), (eff_min_w, eff_min_h)) = crate::linux_render::clamp_initial_window_size(
        window.width,
        window.height,
        config::MIN_WINDOW_WIDTH,
        config::MIN_WINDOW_HEIGHT,
        mon_w,
        mon_h,
    );
    if (w, h) != (window.width, window.height)
        || (eff_min_w, eff_min_h) != (config::MIN_WINDOW_WIDTH, config::MIN_WINDOW_HEIGHT)
    {
        log::info!(
            "Linux initial window clamped from {}x{} (min {}x{}) to {}x{} (min {}x{}) for monitor {}x{} (scale {:.2})",
            window.width,
            window.height,
            config::MIN_WINDOW_WIDTH,
            config::MIN_WINDOW_HEIGHT,
            w,
            h,
            eff_min_w,
            eff_min_h,
            mon_w,
            mon_h,
            scale
        );
    }
    ((w, h), (eff_min_w, eff_min_h))
}

/// One monitor's physical rect in the logical pixels window positions are saved
/// in.
pub fn monitor_rect_in_logical(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
) -> (i32, i32, u32, u32) {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    (
        (x as f64 / scale).round() as i32,
        (y as f64 / scale).round() as i32,
        (width as f64 / scale).round() as u32,
        (height as f64 / scale).round() as u32,
    )
}

/// The title bar corner plus a slice of the window must land on a real screen.
pub fn bounds_are_on_screen(x: i32, y: i32, screens: &[(i32, i32, u32, u32)]) -> bool {
    const REACH: i32 = 120;
    screens.iter().any(|(left, top, width, height)| {
        x + REACH >= *left
            && x <= *left + *width as i32 - 40
            && y >= *top - 10
            && y + 40 <= *top + *height as i32
    })
}

/// Set by a crash rebuild of a visible window that did not have focus (P8).
static REBUILD_WITHOUT_FOCUS: AtomicBool = AtomicBool::new(false);

/// The target a rebuild really builds: the one captured at the crash, unless a
/// summon landed while the rebuild waited and moved the phase to Visible (P5,
/// 1.1.5).
pub fn effective_rebuild_target(captured: RebuildTarget, phase: Phase) -> RebuildTarget {
    if phase == Phase::Visible {
        RebuildTarget::Visible
    } else {
        captured
    }
}

pub fn summon(app: &AppHandle) {
    REBUILD_WITHOUT_FOCUS.store(false, Ordering::SeqCst);
    let actions = app.state::<AppCore>().dispatch(Event::Summon);
    for action in actions {
        apply(app, action);
    }
    // P7: a renderer failure out of sight asks its reload question now.
    #[cfg(windows)]
    crate::webview_hooks::offer_owed_reload(app);
}

pub fn toggle_from_tray(app: &AppHandle) {
    // A tray click moves focus before this runs, so a window that is visible is
    // treated as shown even when it is not the focused one any more (B22). A
    // minimized or hidden window is always summoned.
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let visible = window.is_visible().unwrap_or(false);
        let minimized = window.is_minimized().unwrap_or(false);
        if visible && !minimized && app.state::<AppCore>().phase_now() == Phase::Visible {
            hide_to_tray(app);
            return;
        }
    }
    summon(app);
}

pub fn toggle(app: &AppHandle) {
    let phase = app.state::<AppCore>().phase_now();
    if phase == Phase::Visible {
        if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
            let visible = window.is_visible().unwrap_or(false);
            let focused = window.is_focused().unwrap_or(false);
            let minimized = window.is_minimized().unwrap_or(false);
            if toggle_hides_to_tray(
                visible,
                focused,
                minimized,
                crate::platform::tray_available(),
            ) {
                hide_to_tray(app);
                return;
            }
        }
    }
    summon(app);
}

pub fn hide_to_tray(app: &AppHandle) {
    if !crate::platform::tray_available() {
        log::info!("no tray icon, keeping the window in place");
        return;
    }
    save_window_state(app);
    let actions = app.state::<AppCore>().dispatch(Event::Hide);
    for action in actions {
        apply(app, action);
    }
}

fn apply(app: &AppHandle, action: Action) {
    let window = app.get_webview_window(WINDOW_LABEL);
    match action {
        Action::Show => {
            if let Some(window) = &window {
                if let Err(error) = window.show() {
                    log::warn!("could not show the window: {error}");
                }
            } else {
                log::warn!("show asked for, but there is no window");
            }
        }
        Action::Focus => {
            if let Some(window) = &window {
                crate::platform::raise_window_foreground(window);
            }
        }
        Action::Resume => {
            if let Some(window) = &window {
                crate::platform::resume(window);
            }
        }
        Action::Suspend => {
            if let Some(window) = &window {
                crate::platform::suspend(window);
            }
        }
        Action::HideWindow => {
            if let Some(window) = &window {
                if let Err(error) = window.hide() {
                    log::warn!("could not hide the window: {error}");
                }
            } else {
                log::warn!("hide asked for, but there is no window");
            }
        }
        Action::Destroy => destroy_window(app),
        Action::Recreate => recreate_window(app),
    }
}

fn destroy_window(app: &AppHandle) {
    let core = app.state::<AppCore>();
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        // Nothing to close, so the phase can move straight on.
        crate::icon_anim::on_window_destroyed();
        core.set_phase(Phase::Destroyed);
        return;
    };
    // A suspended controller cannot be resumed once it is gone, and TrySuspend
    // has already been asked for by the Hide transition. Hiding here covers the
    // path where the process was started hidden.
    let _ = window.hide();
    core.destroy_allowed.store(true, Ordering::SeqCst);
    log::info!("destroying the window after the hidden threshold");
    if let Err(error) = window.close() {
        // The window is alive and visible enough to be closed later, so the
        // phase must not claim it is gone, and the hidden clock starts again so
        // the destroy is retried after another full threshold instead of on the
        // next tick (B11).
        log::warn!("could not close the window: {error}");
        core.clear_destroy_allowed();
        core.set_phase(Phase::HiddenSuspended);
        core.rearm_hidden();
        // P6, 1.1.5: a summon that waited for this destroy is still owed, and
        // must not make a later destroy rebuild a window nobody asked for.
        if core.summon_pending.swap(false, Ordering::SeqCst) {
            log::info!("the destroy failed, showing the window the summon asked for");
            summon(app);
        }
    }
}

/// Tray: Destroy now. The same path as the hidden threshold, on demand. The
/// tray greys this item out while destroy is disabled, and checks the flag
/// again here, so a stale menu cannot destroy a protected window.
pub fn destroy_now(app: &AppHandle) {
    let core = app.state::<AppCore>();
    if let Some(reason) = core.destroy_now_refusal() {
        log::info!("destroy now ignored: {reason}");
        return;
    }
    save_window_state(app);
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        crate::platform::suspend(&window);
    }
    core.begin_destroy();
    destroy_window(app);
}

/// Sets crash-rebuild state under the phase lock. `destroy_closing` and
/// `crash_rebuilding` are armed only when a live window handle exists to emit
/// `WindowEvent::Destroyed`; otherwise a rebuild starts cleanly with neither flag set.
pub fn prepare_crash_rebuild(core: &AppCore, window_present: bool) {
    let mut phase = core.phase.lock().expect("phase lock");
    core.destroy_allowed.store(false, Ordering::SeqCst);
    core.destroy_closing.store(window_present, Ordering::SeqCst);
    core.crash_rebuilding
        .store(window_present, Ordering::SeqCst);
    core.summon_pending.store(false, Ordering::SeqCst);
    core.rebuild_pending.store(false, Ordering::SeqCst);
    *phase = Phase::Destroying;
}

/// Clears `destroy_closing` and `crash_rebuilding` when a rebuild exits
/// (success, error, timeout, or spawn failure), and resets `phase` to
/// `Phase::Destroyed` if creation did not succeed.
pub fn finish_rebuild_attempt(core: &AppCore, created_ok: bool) {
    let mut phase = core.phase.lock().expect("phase lock");
    core.destroy_closing.store(false, Ordering::SeqCst);
    core.crash_rebuilding.store(false, Ordering::SeqCst);
    if !created_ok {
        *phase = Phase::Destroyed;
    }
}

/// WebView2's browser process died (failure kind 0). The window cannot show a
/// page again, so it is destroyed and rebuilt on the last recorded muse.ai page
/// (N2, 1.1.4), with the window state saved first (B7). The download counter and
/// reservations are cleared here: the page that owned them is gone and no
/// completion callback can ever run (N8, 1.1.4).
pub fn rebuild_after_process_failure(app: &AppHandle) {
    let core = app.state::<AppCore>();
    save_window_state(app);
    let previous = core.phase_now();
    downloads::window_destroyed();
    let window = app.get_webview_window(WINDOW_LABEL);
    prepare_crash_rebuild(&core, window.is_some());
    if let Some(window) = window {
        let unfocused = previous == Phase::Visible && !window.is_focused().unwrap_or(true);
        REBUILD_WITHOUT_FOCUS.store(unfocused, Ordering::SeqCst);
        if let Err(error) = window.destroy() {
            // The failed window may take itself away; the rebuild waits for it
            // either way, and clears the flags on completion or timeout.
            log::warn!("could not destroy the failed window: {error}");
        }
    }
    rebuild_window(app, rebuild_target(previous));
}

/// Builds the window again once the old one has really gone, and leaves it in
/// `target`. A fixed sleep was the wrong instrument: `create_window` returns
/// early while a window with the label is still registered, so the rebuild is
/// what actually waits and the phase must not say Visible before it can (N3).
fn rebuild_window(app: &AppHandle, target: RebuildTarget) {
    let handle = app.clone();
    let spawned = thread::Builder::new()
        .name("muse-rebuild".to_string())
        .spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while handle.get_webview_window(WINDOW_LABEL).is_some() {
                if std::time::Instant::now() > deadline {
                    log::warn!("the old window is still registered, so the rebuild stops");
                    finish_rebuild_attempt(&handle.state::<AppCore>(), false);
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
            let creator = handle.clone();
            let queued = handle.run_on_main_thread(move || {
                let core = creator.state::<AppCore>();
                let phase = core.phase_now();
                let target = effective_rebuild_target(target, phase);
                let ok = match create_window_in(&creator, target) {
                    Ok(()) => true,
                    Err(error) => {
                        log::error!("could not rebuild the window: {error}");
                        false
                    }
                };
                finish_rebuild_attempt(&core, ok);
                if ok && core.summon_pending.swap(false, Ordering::SeqCst) {
                    summon(&creator);
                }
            });
            if let Err(error) = queued {
                log::error!("could not queue the window rebuild: {error}");
                finish_rebuild_attempt(&handle.state::<AppCore>(), false);
            }
        });
    if let Err(error) = spawned {
        log::error!("could not start the rebuild thread: {error}");
        finish_rebuild_attempt(&app.state::<AppCore>(), false);
    }
}

/// Resets `phase` back to `Phase::Destroyed` if a recreate fails, so later
/// summons never stay wedged at `Phase::Visible` with no live window (R21-05).
pub fn finish_recreate_result(core: &AppCore, ok: bool) {
    if !ok {
        core.set_phase(Phase::Destroyed);
    }
}

/// Shows the live window, or rebuilds it once an in flight destroy has finished.
fn recreate_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let core = app.state::<AppCore>();
        if core.queue_summon_if_destroying() {
            // Keep the window hidden and hand the summon to the destroyed event
            // (or the active crash rebuild thread). Rebuilding here would find
            // the closing window still registered (B12, N1, R21-05).
            log::info!("a summon arrived while the destroy was in flight");
            return;
        }
        // Resume before showing so WebView2 never receives Resume on a visible
        // controller (R21-05).
        crate::platform::resume(&window);
        crate::platform::raise_window_foreground(&window);
        return;
    }
    let handle = app.clone();
    let spawned = thread::Builder::new()
        .name("muse-recreate".to_string())
        .spawn(move || {
            let creator = handle.clone();
            let queued = handle.run_on_main_thread(move || {
                let ok = match create_window(&creator) {
                    Ok(()) => true,
                    Err(error) => {
                        log::error!("could not recreate the window: {error}");
                        false
                    }
                };
                finish_recreate_result(&creator.state::<AppCore>(), ok);
            });
            if let Err(error) = queued {
                log::error!("could not queue the window recreation: {error}");
                finish_recreate_result(&handle.state::<AppCore>(), false);
            }
        });
    if let Err(error) = spawned {
        log::error!("could not start the recreate thread: {error}");
        finish_recreate_result(&app.state::<AppCore>(), false);
    }
}

pub fn screenshot_to_clipboard(app: &AppHandle) {
    match crate::platform::capture_screenshot_to_clipboard() {
        Ok(()) => {
            log::info!("screenshot copied to the clipboard");
            notify::toast(
                app,
                "Screenshot copied",
                "The screen is on the clipboard. Press Ctrl+V to paste it.",
            );
        }
        Err(error) => {
            log::warn!("screenshot failed: {error}");
            notify::toast(app, "Screenshot failed", &error);
        }
    }
    summon(app);
}

pub fn quit(app: &AppHandle) {
    save_window_state(app);
    crate::icon_anim::stop();
    crate::tunnel::stop();
    crate::mcp_server::stop();
    crate::options::close(app);
    log::info!("quitting");
    app.exit(0);
}

/// Changes and writes the config as one locked step.
pub fn change_config(app: &AppHandle, change: impl FnOnce(&mut Config)) {
    let core = app.state::<AppCore>();
    let (_, saved) = core.update_config(change);
    if let Err(error) = saved {
        log::warn!("could not save the config: {error}");
    }
}

pub fn save_window_state(app: &AppHandle) {
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        return;
    };
    // A minimized window reports the restore size it does not have yet, so
    // saving here would overwrite good geometry with a placeholder (N6).
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let maximized = window.is_maximized().ok();
    let size = window.inner_size().ok().map(|size| {
        let size = size.to_logical::<f64>(scale);
        (size.width, size.height)
    });
    let position = window.outer_position().ok().map(|position| {
        let position = position.to_logical::<f64>(scale);
        (position.x.round() as i32, position.y.round() as i32)
    });

    change_config(app, |config| {
        if let Some(maximized) = maximized {
            config.window.maximized = maximized;
        }
        if !config.window.maximized {
            if let Some((width, height)) = size {
                config.window.width = width.round().max(config::MIN_WINDOW_WIDTH as f64) as u32;
                config.window.height = height.round().max(config::MIN_WINDOW_HEIGHT as f64) as u32;
            }
            if let Some((x, y)) = position {
                config.window.x = Some(x);
                config.window.y = Some(y);
            }
        }
    });
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != WINDOW_LABEL {
        return;
    }
    let app = window.app_handle();
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            let core = app.state::<AppCore>();
            if core.take_destroy_allowed_and_mark_closing() {
                save_window_state(app);
                crate::icon_anim::on_window_destroyed();
                *core.phase.lock().expect("phase lock") = Phase::Destroyed;
                log::info!("window destroyed");
                // The page and any download it was running go with the window, so
                // the counter that holds a destroy cannot outlive it (N8).
                crate::downloads::window_destroyed();
                HOLD_LOGGED.store(false, Ordering::SeqCst);
                if core.summon_pending.swap(false, Ordering::SeqCst) {
                    log::info!(
                        "a summon waited for this destroy, rebuilding once the window is gone"
                    );
                    // Building here would find the closing window still
                    // registered and return without a window (B12, N1).
                    *core.rebuild_target.lock().expect("rebuild lock") =
                        Some(RebuildTarget::Visible);
                    core.rebuild_pending.store(true, Ordering::SeqCst);
                    *core.phase.lock().expect("phase lock") = Phase::Destroying;
                }
                return;
            }
            if close_hides_to_tray(false, crate::platform::tray_available()) {
                api.prevent_close();
                first_hide_notice(app);
                hide_to_tray(app);
            } else {
                log::info!("no tray icon, closing quits Rusty Muse");
                quit(app);
            }
        }
        WindowEvent::Destroyed => {
            crate::icon_anim::on_window_destroyed();
            let core = app.state::<AppCore>();
            core.set_destroy_closing(false);
            let from_crash = core.take_crash_rebuilding();
            let pending_rebuild = core.rebuild_pending.swap(false, Ordering::SeqCst);
            let pending_summon = !from_crash && core.summon_pending.swap(false, Ordering::SeqCst);
            if pending_rebuild || pending_summon {
                let target = core
                    .rebuild_target
                    .lock()
                    .expect("rebuild lock")
                    .take()
                    .unwrap_or(RebuildTarget::Visible);
                log::info!("the window is gone, rebuilding it as {target:?}");
                rebuild_window(app, target);
            }
        }
        WindowEvent::Resized(_) if window.is_minimized().unwrap_or(false) => {
            let core = app.state::<AppCore>();
            if core.phase_now() == Phase::Visible {
                log::info!("window minimized, suspending the webview");
                let actions = core.dispatch(Event::Minimize);
                for action in actions {
                    apply(app, action);
                }
            }
        }
        WindowEvent::Resized(_) => {
            // Restored from the taskbar without a summon: the webview was
            // suspended on the way down and needs to come back (B8).
            let core = app.state::<AppCore>();
            if core.phase_now() == Phase::Minimized {
                log::info!("window restored, resuming the webview");
                let actions = core.dispatch(Event::Summon);
                for action in actions {
                    apply(app, action);
                }
            }
            #[cfg(target_os = "linux")]
            crate::platform::sync_webview_layout(app);
        }
        #[cfg(target_os = "linux")]
        WindowEvent::ScaleFactorChanged { .. } => {
            crate::platform::sync_webview_layout(app);
        }
        _ => {}
    }
}

/// The "still running" hint is worth one toast per profile. The flag is written
/// before the toast, so a failing notification channel cannot make the hint
/// appear again on every close (B1).
pub fn should_show_hide_notice(already_shown: bool) -> bool {
    !already_shown
}

fn first_hide_notice(app: &AppHandle) {
    let core = app.state::<AppCore>();
    first_hide_notice_steps(
        core.config_snapshot().first_hide_notice_shown,
        || change_config(app, |config| config.first_hide_notice_shown = true),
        || {
            notify::toast(
                app,
                "Rusty Muse is still running",
                "Rusty Muse is in the notification area. Right click the tray icon and choose Quit Rusty Muse to close it.",
            );
        },
    );
}

/// The two steps in the order they must run: the flag is recorded before the
/// toast is sent, so a failing notification channel cannot make the hint
/// appear again on every close (B1). Returns whether the hint fired.
fn first_hide_notice_steps(
    already_shown: bool,
    record: impl FnOnce(),
    toast: impl FnOnce(),
) -> bool {
    if !should_show_hide_notice(already_shown) {
        return false;
    }
    record();
    toast();
    true
}

pub fn on_run_event(app: &AppHandle, event: &RunEvent) {
    match event {
        RunEvent::ExitRequested { api, code, .. } => {
            save_window_state(app);
            if exit_is_prevented_with_tray(
                code.is_none(),
                system_is_shutting_down(),
                crate::platform::tray_available(),
            ) {
                api.prevent_exit();
            } else {
                crate::icon_anim::stop();
                crate::tunnel::stop();
                crate::mcp_server::stop();
            }
        }
        RunEvent::Exit => {
            crate::icon_anim::stop();
            crate::tunnel::stop();
            crate::mcp_server::stop();
        }
        _ => {}
    }
}

/// Windows is logging off, restarting or shutting down. Hiding to the tray then
/// would make the shutdown wait on us, so the exit is allowed through (B21).
/// On Linux there is no equivalent global flag to read, so this is false.
fn system_is_shutting_down() -> bool {
    crate::platform::system_is_shutting_down()
}

/// The exit rule as a pure function, so the two reasons to let Windows have its
/// way are covered by tests.
pub fn exit_is_prevented(code_is_none: bool, system_shutting_down: bool) -> bool {
    code_is_none && !system_shutting_down
}

/// The same exit rule with the tray included: with no tray icon nothing can
/// bring a hidden window back, so the exit is allowed through.
pub fn exit_is_prevented_with_tray(
    code_is_none: bool,
    system_shutting_down: bool,
    tray_available: bool,
) -> bool {
    exit_is_prevented(code_is_none, system_shutting_down) && tray_available
}

/// Whether a close request that is not a destroy hides to the tray. With no
/// tray it does not: the close quits instead of leaving an unreachable process
/// running.
pub fn close_hides_to_tray(destroy_allowed: bool, tray_available: bool) -> bool {
    !destroy_allowed && tray_available
}

/// Whether the toggle hotkey hides a focused visible window. Without a tray it
/// always summons, because hiding would strand the window.
pub fn toggle_hides_to_tray(
    visible: bool,
    focused: bool,
    minimized: bool,
    tray_available: bool,
) -> bool {
    visible && focused && !minimized && tray_available
}

fn start_threshold_watch(app: AppHandle) {
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(15));
        {
            let core = app.state::<AppCore>();
            let config = core.config_snapshot();
            if !config.destroy_enabled || core.phase_now() != Phase::HiddenSuspended {
                HOLD_LOGGED.store(false, Ordering::SeqCst);
                continue;
            }
            let since = *core.hidden_since.lock().expect("hidden lock");
            let Some(since) = since else {
                continue;
            };
            let threshold = Duration::from_secs(u64::from(config.hidden_threshold_minutes) * 60);
            if since.elapsed() < threshold {
                continue;
            }
            // A download in flight is a user waiting on the window that will
            // run the page's completion callback. Destroying it loses the
            // download (B23). The line is written once per hidden period, not
            // every fifteen seconds for the length of a large download (N8).
            if crate::downloads::downloads_in_flight() {
                if !HOLD_LOGGED.swap(true, Ordering::SeqCst) {
                    log::info!("threshold reached, but a download is still running");
                }
                continue;
            }
            HOLD_LOGGED.store(false, Ordering::SeqCst);
            log::info!(
                "hidden for {} minutes, destroying the webview",
                config.hidden_threshold_minutes
            );
            let actions = core.dispatch(Event::Threshold);
            for action in actions {
                apply(&app, action);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_positions_stay_inside_a_screen() {
        let screens = [(0, 0, 1680, 1050)];
        assert!(bounds_are_on_screen(100, 100, &screens));
        assert!(bounds_are_on_screen(-100, 0, &screens));
        assert!(!bounds_are_on_screen(-5000, 100, &screens));
        assert!(!bounds_are_on_screen(100, 2000, &screens));
    }

    #[test]
    fn a_second_screen_counts_too() {
        let screens = [(0, 0, 1680, 1050), (1680, 0, 1920, 1080)];
        assert!(bounds_are_on_screen(2000, 100, &screens));
    }

    #[test]
    fn a_saved_position_on_a_scaled_display_is_still_on_screen() {
        // A 1920 by 1080 screen at 150 percent is 1280 by 720 logical pixels.
        // The old check compared the saved logical position with the physical
        // rect and rejected a good position (B20). A zero scale must not divide
        // by zero: it falls back to 1.0.
        let screen = monitor_rect_in_logical(0, 0, 1920, 1080, 1.5);
        assert_eq!(screen, (0, 0, 1280, 720));
        assert!(bounds_are_on_screen(900, 500, &[screen]));
        assert!(!bounds_are_on_screen(1300, 500, &[screen]));
        assert_eq!(
            monitor_rect_in_logical(0, 0, 1920, 1080, 0.0),
            (0, 0, 1920, 1080)
        );
        // A second screen to the right keeps its own scale.
        let second = monitor_rect_in_logical(1920, 0, 2560, 1440, 1.0);
        assert!(bounds_are_on_screen(2000, 300, &[screen, second]));
    }

    #[test]
    fn a_summon_waits_for_a_destroy_in_flight() {
        // M1: the flag and the phase move together inside begin_destroy, so the
        // window a summon takes back can no longer be closed underneath the
        // user. The ordering property is what the test pins: after a threshold
        // dispatch, a summon sees the flag before anything else can run.
        let core = AppCore {
            paths: crate::state::Paths {
                profile_gpu_on: std::path::PathBuf::new(),
                profile_gpu_off: std::path::PathBuf::new(),
                config_file: std::path::PathBuf::new(),
            },
            downloads_dir: std::path::PathBuf::new(),
            config: Mutex::new(Config {
                destroy_enabled: true,
                ..Config::default()
            }),
            phase: Mutex::new(Phase::HiddenSuspended),
            hidden_since: Mutex::new(Some(std::time::Instant::now())),
            destroy_allowed: AtomicBool::new(false),
            destroy_closing: AtomicBool::new(false),
            crash_rebuilding: AtomicBool::new(false),
            summon_pending: AtomicBool::new(false),
            rebuild_target: Mutex::new(None),
            rebuild_pending: AtomicBool::new(false),
        };
        let actions = core.dispatch(Event::Threshold);
        assert_eq!(actions, vec![Action::Destroy]);
        // The flag is already up the instant dispatch returns. A summon at this
        // point must queue instead of showing the closing window.
        assert!(core.destroy_in_flight());
        assert_eq!(core.phase_now(), Phase::Destroying);
        assert!(core.take_destroy_allowed_and_mark_closing());
        assert!(!core.destroy_in_flight());
        assert!(core.destroy_in_progress());
        core.set_destroy_closing(false);
        assert!(!core.destroy_in_progress());
        // R21-05: a failed recreate must reset phase back to Destroyed.
        core.set_phase(Phase::Visible);
        finish_recreate_result(&core, false);
        assert_eq!(core.phase_now(), Phase::Destroyed);
    }

    #[test]
    fn crash_rebuild_flags_stay_clear_without_window_and_clear_on_finish() {
        let core = AppCore {
            paths: crate::state::Paths {
                profile_gpu_on: std::path::PathBuf::new(),
                profile_gpu_off: std::path::PathBuf::new(),
                config_file: std::path::PathBuf::new(),
            },
            downloads_dir: std::path::PathBuf::new(),
            config: Mutex::new(Config {
                destroy_enabled: true,
                ..Config::default()
            }),
            phase: Mutex::new(Phase::Visible),
            hidden_since: Mutex::new(None),
            destroy_allowed: AtomicBool::new(true),
            destroy_closing: AtomicBool::new(false),
            crash_rebuilding: AtomicBool::new(false),
            summon_pending: AtomicBool::new(true),
            rebuild_target: Mutex::new(None),
            rebuild_pending: AtomicBool::new(true),
        };

        // Already-gone window must not arm destroy_closing or crash_rebuilding.
        prepare_crash_rebuild(&core, false);
        assert!(!core.destroy_closing.load(Ordering::SeqCst));
        assert!(!core.crash_rebuilding.load(Ordering::SeqCst));
        assert!(!core.destroy_in_progress());
        assert_eq!(core.phase_now(), Phase::Destroying);

        // Live window arms both flags; failed/timed-out rebuild clears both and
        // resets phase to Destroyed so future summons are never suppressed.
        prepare_crash_rebuild(&core, true);
        assert!(core.destroy_closing.load(Ordering::SeqCst));
        assert!(core.crash_rebuilding.load(Ordering::SeqCst));
        assert_eq!(
            core.destroy_now_refusal(),
            Some("a destroy is already closing the window")
        );
        finish_rebuild_attempt(&core, false);
        assert!(!core.destroy_closing.load(Ordering::SeqCst));
        assert!(!core.crash_rebuilding.load(Ordering::SeqCst));
        assert!(!core.queue_summon_if_destroying());
        assert_eq!(core.phase_now(), Phase::Destroyed);

        // Successful rebuild clears both flags while preserving the new phase.
        prepare_crash_rebuild(&core, true);
        core.set_phase(Phase::Visible);
        finish_rebuild_attempt(&core, true);
        assert!(!core.destroy_closing.load(Ordering::SeqCst));
        assert!(!core.crash_rebuilding.load(Ordering::SeqCst));
        assert_eq!(core.phase_now(), Phase::Visible);
    }

    #[test]
    fn a_summon_during_a_crash_rebuild_wins_over_the_captured_target() {
        // P5: the hotkey pressed while the rebuild waited is never lost.
        for captured in [
            RebuildTarget::Hidden,
            RebuildTarget::Minimized,
            RebuildTarget::Visible,
        ] {
            assert_eq!(
                effective_rebuild_target(captured, Phase::Visible),
                RebuildTarget::Visible
            );
            assert_eq!(
                effective_rebuild_target(captured, Phase::Destroying),
                captured
            );
        }
    }

    #[test]
    fn a_rebuilt_window_lands_where_it_was() {
        assert_eq!(
            crate::state::rebuild_target(Phase::Visible),
            RebuildTarget::Visible
        );
        assert_eq!(
            crate::state::rebuild_target(Phase::Minimized),
            RebuildTarget::Minimized
        );
        assert_eq!(
            crate::state::rebuild_target(Phase::HiddenSuspended),
            RebuildTarget::Hidden
        );
        assert_eq!(
            crate::state::rebuild_target(Phase::Destroying),
            RebuildTarget::Hidden
        );
        assert_eq!(
            crate::state::rebuild_target(Phase::Destroyed),
            RebuildTarget::Hidden
        );
    }

    #[test]
    fn windows_shutdown_is_never_held_back() {
        assert!(exit_is_prevented(true, false));
        assert!(!exit_is_prevented(true, true));
        assert!(!exit_is_prevented(false, false));
        assert!(!exit_is_prevented(false, true));
    }

    #[test]
    fn the_gpu_sign_in_notice_fires_only_on_the_first_gpu_off_start() {
        assert!(needs_gpu_sign_in_notice(false, false));
        assert!(!needs_gpu_sign_in_notice(false, true));
        assert!(!needs_gpu_sign_in_notice(true, false));
        assert!(!needs_gpu_sign_in_notice(true, true));
    }

    #[test]
    fn the_still_running_hint_fires_once_per_profile() {
        use std::cell::RefCell;
        let order = RefCell::new(Vec::new());
        let fired = first_hide_notice_steps(
            false,
            || order.borrow_mut().push("record"),
            || order.borrow_mut().push("toast"),
        );
        assert!(fired);
        assert_eq!(
            order.borrow().as_slice(),
            ["record", "toast"] as [&str; 2],
            "a failing notification channel cannot repeat the hint on every close (B1)"
        );
        let calls = RefCell::new(0);
        assert!(!first_hide_notice_steps(
            true,
            || *calls.borrow_mut() += 1,
            || *calls.borrow_mut() += 1
        ));
        assert_eq!(*calls.borrow(), 0, "nothing runs when the hint was shown");
    }

    #[test]
    fn a_close_without_a_tray_quits_instead_of_hiding() {
        assert!(close_hides_to_tray(false, true));
        assert!(!close_hides_to_tray(false, false));
        assert!(!close_hides_to_tray(true, true));
        assert!(!close_hides_to_tray(true, false));
    }

    #[test]
    fn the_hotkey_never_hides_without_a_tray() {
        assert!(toggle_hides_to_tray(true, true, false, true));
        assert!(!toggle_hides_to_tray(true, true, false, false));
        assert!(!toggle_hides_to_tray(true, false, false, true));
        assert!(!toggle_hides_to_tray(true, true, true, true));
        assert!(!toggle_hides_to_tray(false, true, false, true));
    }

    #[test]
    fn exit_is_allowed_when_no_tray_can_restore_the_app() {
        assert!(exit_is_prevented_with_tray(true, false, true));
        assert!(!exit_is_prevented_with_tray(true, false, false));
        assert!(!exit_is_prevented_with_tray(false, false, true));
        assert!(!exit_is_prevented_with_tray(true, true, true));
    }

    // A16-03: no-tray close and OS exit paths must stop the MCP server and
    // tunnel cleanly, matching `quit`.
    #[test]
    fn no_tray_close_and_run_exit_stop_mcp_server_and_tunnel() {
        let src = include_str!("windowing.rs");
        let close_branch = src
            .split("no tray icon, closing quits Rusty Muse")
            .nth(1)
            .and_then(|rest| rest.split("WindowEvent::Destroyed").next())
            .expect("no-tray close branch");
        assert!(
            close_branch.contains("quit(app)")
                || (close_branch.contains("crate::tunnel::stop()")
                    && close_branch.contains("crate::mcp_server::stop()")),
            "no-tray close must stop tunnel and MCP server cleanly"
        );

        let run_event = src
            .split("pub fn on_run_event(")
            .nth(1)
            .and_then(|rest| rest.split("fn system_is_shutting_down(").next())
            .expect("on_run_event body");
        assert!(
            run_event.contains("crate::mcp_server::stop()"),
            "on_run_event exit branches must stop the MCP server cleanly"
        );
    }
}
