//! WebView event handlers for the shell's own link, offline and download rules.
//!
//! On Windows the jobs are done one layer down, directly on the CoreWebView2,
//! because the Tauri navigation and download callbacks never fire for some
//! muse.ai interactions (a github.com click produced no blocked line on 0.1.1,
//! and blob-URL attachments arrived nameless), so WebView2 reports every new
//! window and every download with its suggested name there. The Tauri
//! on_navigation handler stays as a fallback for in-page navigations only: it
//! logs and blocks, it never opens the browser itself. The browser is opened
//! from the NewWindowRequested handler, and a short dedupe window stops the
//! click script and that handler from forwarding the same click twice. Every
//! step fails soft: an interface that is missing at runtime only loses the
//! extra behaviour, never the page.
//!
//! The decisions themselves (click script, dedupe, scheme check, download name
//! cleaning, hide notice data) are shared with the Linux WebKitGTK hooks in
//! `platform/linux.rs`, so both platforms answer a click the same way.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, Url};

#[cfg(windows)]
use std::ffi::OsStr;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use tauri::WebviewWindow;
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2DownloadOperation, ICoreWebView2_4, COREWEBVIEW2_DOWNLOAD_STATE,
    COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_WEB_ERROR_STATUS,
};
#[cfg(windows)]
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, DownloadStartingEventHandler,
    ExecuteScriptCompletedHandler, NavigationCompletedEventHandler, NewWindowRequestedEventHandler,
    ProcessFailedEventHandler, SourceChangedEventHandler, StateChangedEventHandler,
};
#[cfg(windows)]
use windows::core::{Interface, BOOL, PCWSTR, PWSTR};
#[cfg(windows)]
use windows::Win32::System::Com::CoTaskMemFree;

use crate::dialogs;
use crate::dialogs::DownloadAnswer;
use crate::downloads::clean_file_name;
#[cfg(windows)]
use crate::downloads::{
    file_name_from_url, live_target, name_from_content_disposition, release, suggested_name,
};
use crate::navigation::origin_label;
#[cfg(windows)]
use crate::notify;
#[cfg(windows)]
use crate::state::WINDOW_LABEL;
use crate::state::{AppCore, Phase};
#[cfg(windows)]
use crate::tray;

/// Two clicks this far apart with the same URI count as one click.
pub const DEDUPE_WINDOW: Duration = Duration::from_secs(2);

/// Maximum distinct external browser opens allowed in `EXTERNAL_RATE_WINDOW`.
pub const EXTERNAL_RATE_LIMIT: usize = 5;
pub const EXTERNAL_RATE_WINDOW: Duration = Duration::from_secs(10);

/// How long a download notice stays on the tray tooltip before the plain one
/// comes back. The tooltip notice is Windows only: AppIndicator on Linux has no
/// tooltip.
#[cfg(windows)]
const DOWNLOAD_NOTICE: Duration = Duration::from_secs(8);

/// Set when the offline page is showing, so a second failed load does not send
/// the window back to it again and again. The offline view is the WebView2
/// handler's, so this stays with the Windows path.
#[cfg(windows)]
pub(crate) static OFFLINE_SHOWN: AtomicBool = AtomicBool::new(false);

/// Set on the first muse.ai load that completes. A failure before it is a first
/// load that really failed; a failure after it must never replace a working
/// chat with the offline page (B5).
#[cfg(windows)]
pub(crate) static MUSE_LOADED: AtomicBool = AtomicBool::new(false);

/// One crash dialog at a time, however many process failure events follow.
#[cfg(windows)]
static CRASH_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

/// Set when a hidden rebuild creates its window: the first completed load
/// suspends the page again, because the TrySuspend taken right after the build
/// can land while the page is still loading and fail (M4, 1.1.4).
static SUSPEND_ON_FIRST_LOAD: AtomicBool = AtomicBool::new(false);

/// Arms the suspend-on-first-load retry for a hidden rebuild (M4).
/// Linux has no WebView2 suspend call, so the retry stays Windows only.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn arm_hidden_suspend() {
    SUSPEND_ON_FIRST_LOAD.store(true, Ordering::SeqCst);
}

/// Called from every NavigationCompleted. Suspends once after a hidden rebuild
/// has loaded, and only while the window is still hidden: a summon that landed
/// during the load must not be frozen (M4).
#[cfg(windows)]
fn maybe_suspend_after_load(app: &AppHandle) {
    if !SUSPEND_ON_FIRST_LOAD.swap(false, Ordering::SeqCst) {
        return;
    }
    if !suspend_retry_applies(app.state::<AppCore>().phase_now()) {
        return;
    }
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        log::info!("rebuilt window loaded out of sight, suspending the page");
        crate::webview_windows::suspend(&window);
    }
}

/// The first-load suspend retry runs for a rebuild that landed hidden or
/// minimized, and only while it is still there: a summon that landed during
/// the load must not be frozen (M4, P4 in 1.1.5).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn suspend_retry_applies(phase: Phase) -> bool {
    matches!(phase, Phase::HiddenSuspended | Phase::Minimized)
}

/// Set when a renderer failed while the window was hidden or minimized. The
/// reload question waits for the next summon instead of raising a topmost
/// dialog over whatever the user is doing (P7, 1.1.5).
#[cfg(windows)]
static RELOAD_OWED: AtomicBool = AtomicBool::new(false);

/// The reload dialog is asked straight away only while the window is on
/// screen (P7, 1.1.5).
#[cfg(windows)]
pub fn reload_dialog_now(phase: Phase) -> bool {
    phase == Phase::Visible
}

/// Called on every summon: asks the reload question a failure out of sight
/// left owing (P7, 1.1.5).
#[cfg(windows)]
pub fn offer_owed_reload(app: &AppHandle) {
    if RELOAD_OWED.swap(false, Ordering::SeqCst) {
        log::info!("asking about the reload that waited for this summon");
        offer_reload(app);
    }
}

#[cfg(windows)]
fn offer_reload(app: &AppHandle) {
    if CRASH_DIALOG_OPEN.swap(true, Ordering::SeqCst) {
        log::info!("a crash dialog is already open");
        return;
    }
    let failed_app = app.clone();
    thread::spawn(move || {
        let accepted = crate::dialogs::ask_reload();
        CRASH_DIALOG_OPEN.store(false, Ordering::SeqCst);
        if !accepted {
            log::info!("the user kept the failed page as it is");
            return;
        }
        let reload_app = failed_app.clone();
        let queued = failed_app.run_on_main_thread(move || {
            if let Some(window) = reload_app.get_webview_window(WINDOW_LABEL) {
                if let Err(error) = window.reload() {
                    log::warn!("could not reload after a process failure: {error}");
                }
            }
        });
        if let Err(error) = queued {
            log::warn!("could not queue the reload: {error}");
        }
    });
}

/// Samer approved this one narrow exception to the no-injection rule on
/// 2026-12-11, and its extension to partner hosts on 2026-12-15: on 0.1.2 a
/// github.com click and a Ctrl+click did nothing and logged nothing, while
/// right-click then open in new window reached the WebView2 handler, so
/// muse.ai's own script swallows the click before WebView2 sees a navigation.
/// The script only forwards a plain http(s) anchor click on a muse.ai document
/// whose target is not muse.ai to `window.open`, which the NewWindowRequested
/// handler turns into the default browser; partner links in a chat leave the
/// same way, so the chat and the draft are never replaced (B10, 1.1.4). It
/// reads no page content, only the document's own host, writes nothing to the
/// DOM, sends nothing anywhere else, leaves muse.ai anchors, same-page anchors,
/// other schemes and clicks without an anchor alone, does nothing on a sign in
/// partner's own page, and does nothing if it runs twice.
pub const CLICK_FORWARD_TEMPLATE: &str = r#"
(() => {
  if (window.__museExternalLinks) return;
  window.__museExternalLinks = true;
  const museHosts = [__MUSE_HOSTS__];
  const isMuse = (host) => {
    const name = host.toLowerCase().replace(/\.$/, "");
    return museHosts.some((base) => name === base || name.endsWith("." + base));
  };
  let here;
  try { here = new URL(location.href).hostname; } catch (_) { return; }
  if (!here || !isMuse(here)) return;
  document.addEventListener("click", (event) => {
    let anchor = null;
    const path = typeof event.composedPath === "function" ? event.composedPath() : [];
    for (const node of path) {
      if (node && node.tagName === "A" && node.href) { anchor = node; break; }
    }
    if (!anchor) return;
    let url;
    try { url = new URL(anchor.href); } catch (_) { return; }
    if (url.protocol !== "http:" && url.protocol !== "https:") return;
    if (isMuse(url.hostname)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    window.open(anchor.href, "_blank");
  }, true);
})();
"#;

/// The host list in the injected script is generated from the Rust constant, so
/// the page and the shell can never disagree about which hosts stay inside.
pub fn click_forward_script() -> String {
    let hosts = crate::navigation::MUSE_HOSTS
        .iter()
        .map(|host| format!("{host:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    CLICK_FORWARD_TEMPLATE.replace("__MUSE_HOSTS__", &hosts)
}

/// Sliding-window limiter for distinct external URL opens so a rogue script on
/// an allowlisted host cannot spam browser tabs.
pub struct ExternalOpenLimiter {
    recent: Vec<Instant>,
    max_opens: usize,
    window: Duration,
}

impl ExternalOpenLimiter {
    pub fn new(max_opens: usize, window: Duration) -> Self {
        Self {
            recent: Vec::new(),
            max_opens,
            window,
        }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        self.recent.retain(|at| {
            now.checked_duration_since(*at)
                .is_some_and(|elapsed| elapsed < self.window)
        });
        if self.recent.len() >= self.max_opens {
            return false;
        }
        self.recent.push(now);
        true
    }
}

/// Only user-initiated new window requests may open the default browser (F-15).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn allow_new_window(user_initiated: bool) -> bool {
    user_initiated
}

static LAST_EXTERNAL: Mutex<Option<(String, Instant)>> = Mutex::new(None);
static EXTERNAL_LIMITER: Mutex<Option<ExternalOpenLimiter>> = Mutex::new(None);

/// True when the same URI was already opened for the browser inside
/// `DEDUPE_WINDOW`. Pure so the window logic can be unit tested; the caller
/// still records the attempt when this returns false.
pub fn is_recent_duplicate(last: Option<(&str, Instant)>, uri: &str, now: Instant) -> bool {
    match last {
        Some((seen, at)) => {
            seen == uri
                && now
                    .checked_duration_since(at)
                    .is_some_and(|elapsed| elapsed < DEDUPE_WINDOW)
        }
        None => false,
    }
}

fn should_open_externally(uri: &str, now: Instant) -> Result<(), &'static str> {
    let mut last = LAST_EXTERNAL.lock().expect("external link state");
    if is_recent_duplicate(
        last.as_ref().map(|(seen, at)| (seen.as_str(), *at)),
        uri,
        now,
    ) {
        return Err("duplicate");
    }
    let mut limiter_slot = EXTERNAL_LIMITER.lock().expect("external rate limit state");
    let limiter = limiter_slot
        .get_or_insert_with(|| ExternalOpenLimiter::new(EXTERNAL_RATE_LIMIT, EXTERNAL_RATE_WINDOW));
    if !limiter.allow(now) {
        return Err("rate_limited");
    }
    *last = Some((uri.to_string(), now));
    Ok(())
}

/// Only these schemes are handed to the default browser. A `file:`, `ms-` or
/// custom scheme URI from the page would otherwise start whatever handler is
/// registered for it (B6).
pub fn browser_can_open(scheme: &str) -> bool {
    matches!(scheme, "http" | "https")
}

/// Opens a URI from the page in the default browser, once per click. The WebView2
/// handler is the only caller: the Tauri navigation callback refuses an outside
/// host and logs it, but it never forwards, so nothing opens twice (D9).
pub fn open_blocked(app: &AppHandle, url: &Url) {
    let uri = url.as_str().to_string();
    if !browser_can_open(url.scheme()) {
        // A page cannot hand the shell a scheme handler to run (B6).
        log::info!("ignored a {} uri from the page", url.scheme());
        return;
    }
    match should_open_externally(&uri, Instant::now()) {
        Ok(()) => {}
        Err("duplicate") => {
            log::info!("external link already opened origin={}", origin_label(url));
            return;
        }
        Err(_) => {
            log::warn!("external link rate limited origin={}", origin_label(url));
            return;
        }
    }
    match tauri_plugin_opener::OpenerExt::opener(app).open_url(&uri, None::<&str>) {
        Ok(()) => log::info!("opened in the default browser origin={}", origin_label(url)),
        Err(error) => log::warn!("could not open the default browser: {error}"),
    }
}

/// Installs the handlers on every created window, recreations included.
#[cfg(windows)]
pub fn install(window: &WebviewWindow, app: &AppHandle, downloads_dir: &Path) {
    // Both flags belong to the page that just went away, not to the process. A
    // rebuild starts a fresh page that has loaded nothing, so it must be allowed
    // the offline page and its first load all over again (N5).
    OFFLINE_SHOWN.store(false, Ordering::SeqCst);
    MUSE_LOADED.store(false, Ordering::SeqCst);
    RELOAD_OWED.store(false, Ordering::SeqCst);
    let hook_app = app.clone();
    let source_app = app.clone();
    let nav_app = app.clone();
    let failed_app = app.clone();
    let download_app = app.clone();
    let downloads_dir = downloads_dir.to_path_buf();

    let result = window.with_webview(move |platform| {
        let controller = platform.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log::warn!("webview hooks not installed, no core webview: {error}");
                return;
            }
        };

        log::info!("downloads folder: {}", downloads_dir.display());
        install_click_forwarding(&core);

        let new_window_handler =
            NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else { return Ok(()) };
                if let Err(error) = unsafe { args.SetHandled(true) } {
                    log::warn!("could not mark the new window handled: {error}");
                }
                let text = read_wide(|uri| unsafe { args.Uri(uri) }).unwrap_or_default();
                let Ok(url) = text.parse::<Url>() else {
                    return Ok(());
                };
                // M8: the request args say whether a user gesture is behind the
                // window. A page opening windows on its own is a different
                // symptom from a click the user made, so the log separates them.
                let mut by_user = BOOL(0);
                let _ = unsafe { args.IsUserInitiated(&mut by_user) };
                let user_initiated = by_user.0 != 0;
                log::info!(
                    "new window requested origin={} user_initiated={user_initiated}",
                    origin_label(&url)
                );
                if !allow_new_window(user_initiated) {
                    log::info!(
                        "ignored non-user-initiated new window request origin={}",
                        origin_label(&url)
                    );
                    return Ok(());
                }
                // A partner sign in page opened in a new window leaves for the
                // browser like any other link: navigating the window in place
                // would replace the chat and the draft being typed there (B10,
                // 1.1.3). Sign in keeps working through normal navigation, which
                // the allowlist still answers inside the window.
                if crate::navigation::new_window_opens_in_browser(&url) {
                    open_blocked(&hook_app, &url);
                } else {
                    log::info!(
                        "new window request left alone origin={}",
                        origin_label(&url)
                    );
                }
                Ok(())
            }));
        let mut token = 0i64;
        if let Err(error) = unsafe { core.add_NewWindowRequested(&new_window_handler, &mut token) }
        {
            log::warn!("new window handler not installed: {error}");
        }

        // The startup network probe that used to decide between muse.ai and the
        // offline page is gone: it blocked the first paint. The page now says so
        // itself when its first load fails, and only once per outage.
        let navigation_handler =
            NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                let (Some(sender), Some(args)) = (sender, args) else {
                    return Ok(());
                };
                let mut success = BOOL(1);
                let _ = unsafe { args.IsSuccess(&mut success) };
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS(0);
                let _ = unsafe { args.WebErrorStatus(&mut status) };
                let source = read_wide(|url| unsafe { sender.Source(url) }).unwrap_or_default();
                let host = match Url::parse(&source) {
                    Ok(url) => url.host_str().unwrap_or_default().to_string(),
                    Err(_) => String::new(),
                };
                if success.as_bool() {
                    if crate::navigation::is_muse_host(&host) {
                        MUSE_LOADED.store(true, Ordering::SeqCst);
                        OFFLINE_SHOWN.store(false, Ordering::SeqCst);
                        // N2: this is the chat a crash rebuild goes back to.
                        if let Ok(url) = source.parse::<Url>() {
                            nav_app.state::<AppCore>().record_muse_url(&url);
                        }
                    }
                    maybe_suspend_after_load(&nav_app);
                    return Ok(());
                }
                let loaded_before = MUSE_LOADED.load(Ordering::SeqCst);
                if !crate::navigation::offline_fallback_allowed(
                    status.0,
                    loaded_before,
                    OFFLINE_SHOWN.load(Ordering::SeqCst),
                ) {
                    log::warn!(
                        "muse.ai did not load (status {}, loaded before: {loaded_before})",
                        status.0
                    );
                    maybe_suspend_after_load(&nav_app);
                    return Ok(());
                }
                OFFLINE_SHOWN.store(true, Ordering::SeqCst);
                log::warn!("muse.ai did not load, showing the offline page");
                match crate::navigation::OFFLINE_PAGE.parse::<Url>() {
                    Ok(url) => {
                        if let Some(window) = nav_app.get_webview_window(WINDOW_LABEL) {
                            if let Err(error) = window.navigate(url) {
                                log::warn!("could not show the offline page: {error}");
                            }
                        }
                    }
                    Err(error) => log::warn!("the offline page address is invalid: {error}"),
                }
                maybe_suspend_after_load(&nav_app);
                Ok(())
            }));
        let mut token = 0i64;
        if let Err(error) = unsafe { core.add_NavigationCompleted(&navigation_handler, &mut token) }
        {
            log::warn!("navigation handler not installed: {error}");
        }

        // P1, 1.1.5: muse.ai moves between chats inside the page, which fires
        // no NavigationCompleted. SourceChanged fires on every address change,
        // in-page ones included, so the crash and recreate target is the chat
        // on screen. Same filter as before: https muse.ai only (P9).
        let source_handler = SourceChangedEventHandler::create(Box::new(move |sender, _args| {
            let Some(sender) = sender else { return Ok(()) };
            let source = read_wide(|url| unsafe { sender.Source(url) }).unwrap_or_default();
            if let Ok(url) = source.parse::<Url>() {
                source_app.state::<AppCore>().record_muse_url(&url);
            }
            Ok(())
        }));
        let mut token = 0i64;
        if let Err(error) = unsafe { core.add_SourceChanged(&source_handler, &mut token) } {
            log::warn!("source changed handler not installed: {error}");
        }

        // A dead renderer process leaves a blank window with no clue. The panic
        // hook covers the shell; this covers WebView2. Kinds 1 and 2 are the
        // renderer exits: one dialog, then a reload. Kind 0 is the whole browser
        // process, which no reload can fix, so the window is rebuilt instead.
        // Every other kind is a subprocess and only worth a log line (B7).
        let process_failed = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(0);
            if let Some(args) = args.as_ref() {
                let _ = unsafe { args.ProcessFailedKind(&mut kind) };
            }
            log::error!("the webview process failed (kind {})", kind.0);
            match crate::navigation::failure_response(kind.0) {
                crate::navigation::FailureResponse::Ignore => {}
                crate::navigation::FailureResponse::Rebuild => {
                    let rebuild_app = failed_app.clone();
                    if let Err(error) = failed_app.run_on_main_thread(move || {
                        crate::windowing::rebuild_after_process_failure(&rebuild_app);
                    }) {
                        log::warn!("could not queue the rebuild: {error}");
                    }
                }
                crate::navigation::FailureResponse::OfferReload => {
                    if reload_dialog_now(failed_app.state::<AppCore>().phase_now()) {
                        offer_reload(&failed_app);
                    } else {
                        RELOAD_OWED.store(true, Ordering::SeqCst);
                        log::info!("the page failed out of sight, the reload waits for a summon");
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        if let Err(error) = unsafe { core.add_ProcessFailed(&process_failed, &mut token) } {
            log::warn!("process failed handler not installed: {error}");
        }

        let download_handler =
            DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else { return Ok(()) };
                let operation = unsafe { args.DownloadOperation() }.ok();
                let url = download_url(operation.as_ref());
                let disposition = operation.as_ref().and_then(|operation| {
                    read_wide(|path| unsafe { operation.ContentDisposition(path) })
                });
                let default_path = read_wide(|path| unsafe { args.ResultFilePath(path) });
                if let Some(path) = &default_path {
                    log::info!("WebView2 default download path: {path}");
                }
                let suggested = disposition
                    .as_deref()
                    .and_then(name_from_content_disposition)
                    .or_else(|| default_path.as_deref().and_then(suggested_name));
                let name = cleaned_or_default(
                    &suggested
                        .or_else(|| url.as_ref().map(file_name_from_url))
                        .unwrap_or_default(),
                );
                let target = live_target(&downloads_dir, &name);
                let wide: Vec<u16> = OsStr::new(&target)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                if let Err(error) = unsafe { args.SetResultFilePath(PCWSTR(wide.as_ptr())) } {
                    log::warn!("could not set the download target: {error}");
                }
                if let Err(error) = unsafe { args.SetHandled(true) } {
                    log::warn!("could not mark the download handled: {error}");
                }
                log::info!("download starting, saving to {}", target.display());
                crate::downloads::download_started();
                notify::toast(
                    &download_app,
                    "Download started",
                    &format!("{name} is downloading to your Downloads folder."),
                );
                tray::set_tooltip(&download_app, &format!("Downloading {name}"));
                if let Some(operation) = operation {
                    watch_download(&download_app, &operation, &name, target);
                } else {
                    // Nothing can report this download's end, so it must not hold
                    // the window alive forever.
                    log::warn!("download has no operation to watch, its finish is not logged");
                    crate::downloads::download_finished();
                    release(&target);
                }
                Ok(())
            }));
        let mut token = 0i64;
        match core.cast::<ICoreWebView2_4>() {
            Ok(core4) => {
                if let Err(error) =
                    unsafe { core4.add_DownloadStarting(&download_handler, &mut token) }
                {
                    log::warn!("download handler not installed: {error}");
                }
            }
            Err(error) => log::warn!("download handler not installed, no core webview 4: {error}"),
        }
    });

    if let Err(error) = result {
        log::warn!("webview hooks not installed, the Tauri fallback stays: {error}");
    }
}

#[cfg(windows)]
fn install_click_forwarding(core: &ICoreWebView2) {
    let script: Vec<u16> = click_forward_script()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let registered =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|error_code, _id| {
            if error_code.is_ok() {
                log::info!("click forwarding script registered for every new document");
            } else {
                log::warn!("click forwarding script not registered: {error_code:?}");
            }
            Ok(())
        }));
    if let Err(error) =
        unsafe { core.AddScriptToExecuteOnDocumentCreated(PCWSTR(script.as_ptr()), &registered) }
    {
        log::warn!("click forwarding script not registered: {error}");
    }

    let executed = ExecuteScriptCompletedHandler::create(Box::new(|error_code, _result| {
        if error_code.is_ok() {
            log::info!("click forwarding script injected into the current page");
        } else {
            log::warn!("click forwarding script not injected: {error_code:?}");
        }
        Ok(())
    }));
    if let Err(error) = unsafe { core.ExecuteScript(PCWSTR(script.as_ptr()), &executed) } {
        log::warn!("click forwarding script not injected: {error}");
    }
}

/// Reads a WebView2 owned wide string and frees it. Every `PWSTR` the API hands
/// back is allocated with `CoTaskMemAlloc`; reading it without freeing leaks
/// once per event, and these events fire for every download and new window.
#[cfg(windows)]
pub(crate) fn read_wide(
    get: impl FnOnce(&mut PWSTR) -> windows::core::Result<()>,
) -> Option<String> {
    let mut value = PWSTR::null();
    get(&mut value).ok()?;
    if value.is_null() {
        return None;
    }
    let text = unsafe { value.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(value.0 as *const std::ffi::c_void)) };
    text.filter(|text| !text.is_empty())
}

#[cfg(windows)]
fn download_url(operation: Option<&ICoreWebView2DownloadOperation>) -> Option<Url> {
    let operation = operation?;
    read_wide(|uri| unsafe { operation.Uri(uri) })?.parse().ok()
}

/// Toasts when the download completes or fails. The Tauri finished event no
/// longer exists for these downloads, so the state change carries both.
#[cfg(windows)]
fn watch_download(
    app: &AppHandle,
    operation: &ICoreWebView2DownloadOperation,
    name: &str,
    target: PathBuf,
) {
    let app = app.clone();
    let name = name.to_string();
    // The handler owns the target it is given, so the failed-registration
    // branch below releases its own copy (N8, 1.1.4).
    let reserved = target.clone();
    let handler = StateChangedEventHandler::create(Box::new(move |sender, _args| {
        let Some(operation) = sender else {
            // The event fired, so this download is over either way. Without the
            // operation its state cannot be read, but the counter and the
            // reservation must not stick (N8, 1.1.4).
            log::warn!("download state changed without an operation, its finish is not logged");
            release(&target);
            crate::downloads::download_finished();
            return Ok(());
        };
        let mut state = COREWEBVIEW2_DOWNLOAD_STATE(0);
        if let Err(error) = unsafe { operation.State(&mut state) } {
            // Same: the end happened, only its kind is unknown (N8, 1.1.4).
            log::warn!("could not read the download state: {error}");
            release(&target);
            crate::downloads::download_finished();
            return Ok(());
        }
        if state.0 == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED.0 {
            log::info!("download finished: {name}");
            release(&target);
            crate::downloads::download_finished();
            notify::toast(
                &app,
                "Download complete",
                &format!("{name} is in your Downloads folder."),
            );
            tray::set_tooltip(&app, &format!("Download complete: {name}"));
            tray::restore_tooltip_after(&app, DOWNLOAD_NOTICE);
            offer_download_dialog(&app, &name);
        } else if state.0 == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED.0 {
            log::warn!("download failed: {name}");
            release(&target);
            crate::downloads::download_finished();
            notify::toast(&app, "Download failed", &format!("{name} was not saved."));
            tray::set_tooltip(&app, &format!("Download failed: {name}"));
            tray::restore_tooltip_after(&app, DOWNLOAD_NOTICE);
        }
        Ok(())
    }));
    let mut token = 0i64;
    if let Err(error) = unsafe { operation.add_StateChanged(&handler, &mut token) } {
        // Nothing can report this download's end, so it must not hold the
        // window alive or keep its name reserved (N8, 1.1.4).
        log::warn!("download state handler not installed: {error}");
        release(&reserved);
        crate::downloads::download_finished();
    }
}

/// The guaranteed report that a download finished. Windows can refuse a toast,
/// this dialog cannot be refused, so it runs on its own thread, names the file
/// and offers the folder. Silence when the tray option is off or a dialog is
/// already up. Linux calls the shared dialog helper directly from its download
/// handler, so the Windows hook keeps this wrapper.
#[cfg(windows)]
pub(crate) fn offer_download_dialog(app: &AppHandle, name: &str) {
    open_downloads_folder_after_dialog(app, name);
}

/// Shows the download-complete dialog and opens the folder when the answer asks
/// for it. Shared by the Windows hook path and the Linux download path.
pub(crate) fn open_downloads_folder_after_dialog(app: &AppHandle, name: &str) {
    let Some(core) = app.try_state::<AppCore>() else {
        return;
    };
    if !core.config_snapshot().download_complete_dialog {
        return;
    }
    let folder = core.downloads_dir.to_string_lossy().to_string();
    let app = app.clone();
    let name = name.to_string();
    thread::spawn(move || match dialogs::download_complete(&name, &folder) {
        Some(DownloadAnswer::OpenFolder) => {
            if let Err(error) =
                tauri_plugin_opener::OpenerExt::opener(&app).open_path(folder, None::<&str>)
            {
                log::warn!("could not open the downloads folder: {error}");
            }
        }
        Some(DownloadAnswer::Close) => {}
        None => log::info!("a download dialog is already open, nothing new to show"),
    });
}

/// Name cleaning is shared with the Tauri fallback name logic; test it here so
/// both callers stay honest.
pub fn cleaned_or_default(name: &str) -> String {
    let cleaned = clean_file_name(name);
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_same_uri_inside_the_window_is_a_duplicate() {
        let now = Instant::now();
        assert!(!is_recent_duplicate(None, "https://x/", now));
        assert!(is_recent_duplicate(
            Some(("https://x/", now)),
            "https://x/",
            now
        ));
        assert!(!is_recent_duplicate(
            Some(("https://x/", now)),
            "https://y/",
            now
        ));
    }

    #[test]
    fn the_same_uri_after_the_window_is_new_again() {
        let now = Instant::now();
        let later = now + DEDUPE_WINDOW;
        assert!(!is_recent_duplicate(
            Some(("https://x/", now)),
            "https://x/",
            later
        ));
    }

    #[test]
    fn non_user_initiated_new_window_is_rejected() {
        assert!(allow_new_window(true));
        assert!(!allow_new_window(false));
    }

    #[test]
    fn external_open_limiter_caps_bursts_and_recovers() {
        let mut limiter = ExternalOpenLimiter::new(3, Duration::from_secs(10));
        let start = Instant::now();
        assert!(limiter.allow(start));
        assert!(limiter.allow(start + Duration::from_secs(1)));
        assert!(limiter.allow(start + Duration::from_secs(2)));
        assert!(!limiter.allow(start + Duration::from_secs(3)));
        assert!(limiter.allow(start + Duration::from_secs(11)));
    }

    #[test]
    fn a_clock_that_went_back_is_not_a_duplicate() {
        let now = Instant::now();
        assert!(!is_recent_duplicate(
            Some(("https://x/", now + DEDUPE_WINDOW)),
            "https://x/",
            now
        ));
    }

    fn hosts_in_script(script: &str, marker: &str) -> Vec<String> {
        let start = script
            .find(marker)
            .expect("the script declares its host list");
        let rest = &script[start + marker.len()..];
        let end = rest.find(']').expect("the host list ends");
        rest[..end]
            .split(',')
            .map(|entry| entry.trim().trim_matches('"').to_string())
            .filter(|entry| !entry.is_empty())
            .collect()
    }

    #[test]
    fn click_script_and_the_rust_muse_hosts_agree_in_both_directions() {
        let script = click_forward_script();
        let mut generated = hosts_in_script(&script, "const museHosts = [");
        let mut rust: Vec<String> = crate::navigation::MUSE_HOSTS
            .iter()
            .map(|host| host.to_string())
            .collect();
        generated.sort();
        rust.sort();
        assert_eq!(
            generated, rust,
            "the injected host list must be generated from the Rust constant"
        );
        for host in &rust {
            assert!(
                script.contains(&format!("\"{host}\"")),
                "the script must keep {host} inside"
            );
        }
        assert!(script.contains("__museExternalLinks"));
        assert!(script.contains("window.open(anchor.href, \"_blank\")"));
        // The partner hosts are deliberately absent: they leave through the same
        // forwarding as any other outside link (B10, 1.1.4).
        for partner in ["facebook.com", "meta.com", "instagram.com"] {
            assert!(
                !crate::navigation::MUSE_HOSTS.contains(&partner),
                "{partner} must not be a muse host"
            );
        }
    }

    #[test]
    fn the_script_decision_matches_the_shell_decision() {
        // Both sides of the parity: whatever the script forwards, the pure
        // decision in navigation.rs also sends to the browser, and the reverse.
        let script = click_forward_script();
        assert!(script.contains("if (!here || !isMuse(here)) return;"));
        for (document, target, forwarded) in [
            ("muse.ai", "https://www.facebook.com/plan", true),
            ("muse.ai", "https://facebook.com/", true),
            ("muse.ai", "https://meta.com/", true),
            ("muse.ai", "https://instagram.com/", true),
            ("muse.ai", "https://github.com/x/y", true),
            ("muse.ai", "https://muse.ai/watch/abc", false),
            ("muse.ai", "https://sub.muse.ai/", false),
            ("www.facebook.com", "https://www.facebook.com/help", false),
            ("www.facebook.com", "https://github.com/x/y", false),
            ("tauri.localhost", "https://github.com/x/y", false),
        ] {
            assert_eq!(
                crate::navigation::click_opens_in_browser(document, &target.parse().unwrap()),
                forwarded,
                "{document} to {target}"
            );
        }
    }

    #[test]
    fn cleaned_names_fall_back_to_download() {
        assert_eq!(cleaned_or_default("clip.mp4"), "clip.mp4");
        assert_eq!(cleaned_or_default("  ..  "), "download");
        assert_eq!(cleaned_or_default("a/b\\c:d"), "abcd");
    }

    #[test]
    fn the_first_load_suspend_retry_covers_hidden_and_minimized_only() {
        // P4: a minimized rebuild gets the same retry as a hidden one, and a
        // summon that landed during the load is never frozen.
        assert!(suspend_retry_applies(Phase::HiddenSuspended));
        assert!(suspend_retry_applies(Phase::Minimized));
        assert!(!suspend_retry_applies(Phase::Visible));
        assert!(!suspend_retry_applies(Phase::Destroying));
        assert!(!suspend_retry_applies(Phase::Destroyed));
    }

    #[cfg(windows)]
    #[test]
    fn the_reload_dialog_waits_while_the_window_is_out_of_sight() {
        // P7: no topmost dialog over other work while Rusty Muse is in the tray.
        assert!(reload_dialog_now(Phase::Visible));
        for phase in [
            Phase::Minimized,
            Phase::HiddenSuspended,
            Phase::Destroying,
            Phase::Destroyed,
        ] {
            assert!(!reload_dialog_now(phase), "{phase:?} defers the dialog");
        }
    }
}
