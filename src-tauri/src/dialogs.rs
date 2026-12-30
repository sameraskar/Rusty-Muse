//! Native dialogs for the prompts the shell owns: update availability, retry,
//! download complete and the support log. No HTML, no webview, so a prompt
//! still works when the page is suspended or the window is destroyed.
//!
//! Windows uses task dialogs and message boxes. Linux uses GTK dialogs on the
//! main loop, including the update prompts for both AppImage auto-update and
//! `.deb` manual update notices.

/// An approval dialog left unanswered this long answers Deny by itself.
const APPROVAL_TIMEOUT_SECS: u64 = 120;

/// The exact effects of the Kill Switch, shown before it runs on both platforms.
const KILL_SWITCH_EFFECTS: &str = "Exact effects:\n\
    - Stops the MCP bridge and the tunnel\n\
    - Rotates the bridge bearer token; paste the new token into the muse.ai connector afterwards\n\
    - Revokes Trusted chat tokens and sets file access and computer use to Off\n\
    - Stops the processes Rusty Muse started for the AI and the child processes it can still find\n\
    - Processes it started with administrator or root rights may survive; the notification afterwards says how many, and the next press tries them again\n\
    - Cancels any approval that is still open\n\
    - Starts a 30-minute cooldown before Trusted chat can be used again\n\n\
    Tip: Press Ctrl+Alt+Shift+K a second time while this dialog is open for an emergency bypass stop.";

/// The answer to the update prompt. Closing the dialog counts as Later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Install,
    Later,
    Notes,
}

/// What the person chose on the download dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadAnswer {
    OpenFolder,
    Close,
}

/// What the person chose when Linux WebProcess resets hit the loop cap.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxRecoveryChoice {
    RelaunchSafeMode,
    Retry,
    SaveLog,
    Quit,
}

/// How an approval dialog ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Approved,
    Denied,
    TimedOut,
    Busy,
}

/// The audit reason recorded for an approval outcome.
pub fn approval_audit_reason(outcome: ApprovalOutcome) -> &'static str {
    match outcome {
        ApprovalOutcome::Approved => "approved",
        ApprovalOutcome::Denied => "user denied approval dialog",
        ApprovalOutcome::TimedOut => "approval timed out after 120 s",
        ApprovalOutcome::Busy => {
            "approval refused while another approval or kill switch dialog is already open"
        }
    }
}

/// A caption no other open approval box shares, so the timeout thread
/// finds its own box and no other.
#[cfg(any(windows, test))]
pub fn unique_caption(base: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{base} [{n}]")
}

#[cfg(windows)]
mod windows_impl {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use windows::core::{HRESULT, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::Controls::{
        TaskDialogIndirect, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS,
        TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER, TDF_POSITION_RELATIVE_TO_WINDOW,
        TDF_SHOW_MARQUEE_PROGRESS_BAR, TDM_CLICK_BUTTON, TDM_SET_PROGRESS_BAR_MARQUEE, TDN_CREATED,
        TDN_TIMER,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, MessageBoxW, PostMessageW, SendMessageW, IDNO, IDOK, IDRETRY, IDYES,
        MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MB_RETRYCANCEL,
        MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MB_YESNOCANCEL, MESSAGEBOX_RESULT,
        MESSAGEBOX_STYLE, WM_COMMAND,
    };

    use super::{
        ApprovalOutcome, Choice, DownloadAnswer, APPROVAL_TIMEOUT_SECS, KILL_SWITCH_EFFECTS,
    };

    const UPDATE_NOW: i32 = 1000;
    const LATER: i32 = 1001;
    const VIEW_NOTES: i32 = 1002;

    fn ask(title: &str, body: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
        let title = HSTRING::from(title);
        let body = HSTRING::from(body);
        unsafe { MessageBoxW(None, &body, &title, style | MB_TOPMOST | MB_SETFOREGROUND) }
    }

    /// Update now, Later, or read the release notes. The three answers are real
    /// buttons on a task dialog; a machine where that call fails falls back to
    /// the message box so the update can still be offered.
    pub fn ask_install_update(version: &str, notes: &str) -> Choice {
        let _modal = crate::own_ui::dialog_guard();
        let title = HSTRING::from("Rusty Muse update");
        let heading = HSTRING::from(format!("Rusty Muse {version} is ready to install"));
        let body = HSTRING::from(notes.trim().to_string());
        let labels = [
            HSTRING::from("Update now"),
            HSTRING::from("Later"),
            HSTRING::from("View release notes"),
        ];
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: UPDATE_NOW,
                pszButtonText: PCWSTR(labels[0].as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: LATER,
                pszButtonText: PCWSTR(labels[1].as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: VIEW_NOTES,
                pszButtonText: PCWSTR(labels[2].as_ptr()),
            },
        ];

        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
            pszWindowTitle: PCWSTR(title.as_ptr()),
            pszMainInstruction: PCWSTR(heading.as_ptr()),
            pszContent: PCWSTR(body.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: UPDATE_NOW,
            ..Default::default()
        };

        let mut pressed = 0i32;
        let shown =
            unsafe { TaskDialogIndirect(&config, Some(&mut pressed as *mut i32), None, None) };
        match shown {
            Ok(()) => match pressed {
                UPDATE_NOW => Choice::Install,
                VIEW_NOTES => Choice::Notes,
                _ => Choice::Later,
            },
            Err(error) => {
                log::warn!("the update dialog could not be shown: {error}");
                let text = format!("{heading}\n\n{}", body);
                match ask(
                    "Rusty Muse update",
                    &text,
                    MB_YESNOCANCEL | MB_ICONINFORMATION,
                ) {
                    answer if answer == IDYES => Choice::Install,
                    answer if answer == IDNO => Choice::Later,
                    _ => Choice::Notes,
                }
            }
        }
    }

    const BRIDGE_DENY: i32 = 1010;
    const BRIDGE_APPROVE: i32 = 1011;

    /// Native approval dialog for file writes and computer-use actions.
    /// Default button is ALWAYS Deny so Enter or closing rejects safely.
    pub fn ask_bridge_approval(title: &str, heading: &str, detail: &str) -> ApprovalOutcome {
        // Atomically claim the sole modal slot (A11-02); blocks AI input and
        // screenshots while the dialog is open and refuses concurrent bursts.
        let Some(_modal) = crate::own_ui::try_dialog_guard() else {
            return ApprovalOutcome::Busy;
        };
        let caption = HSTRING::from(title);
        let main_heading = HSTRING::from(heading);
        let text = HSTRING::from(detail);
        let labels = [HSTRING::from("Deny"), HSTRING::from("Approve")];
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: BRIDGE_DENY,
                pszButtonText: PCWSTR(labels[0].as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: BRIDGE_APPROVE,
                pszButtonText: PCWSTR(labels[1].as_ptr()),
            },
        ];
        let timed_out = AtomicBool::new(false);
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION
                | TDF_POSITION_RELATIVE_TO_WINDOW
                | TDF_CALLBACK_TIMER,
            pszWindowTitle: PCWSTR(caption.as_ptr()),
            pszMainInstruction: PCWSTR(main_heading.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: BRIDGE_DENY,
            pfCallback: Some(approval_callback),
            lpCallbackData: &timed_out as *const AtomicBool as isize,
            ..Default::default()
        };
        let mut pressed = 0i32;
        match unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) } {
            Ok(()) => {
                if pressed == BRIDGE_APPROVE {
                    ApprovalOutcome::Approved
                } else if timed_out.load(Ordering::SeqCst) {
                    log::info!("approval timed out after {APPROVAL_TIMEOUT_SECS} s; denied");
                    ApprovalOutcome::TimedOut
                } else {
                    ApprovalOutcome::Denied
                }
            }
            Err(error) => {
                log::warn!("bridge approval dialog failed, using message box fallback: {error}");
                let fallback = format!("{heading}\n\n{detail}");
                approval_message_box(title, &fallback)
            }
        }
    }

    /// The message box fallback for the approval dialog. A helper thread
    /// presses No once the box has been open for the timeout. A Yes/No box
    /// ignores `WM_CLOSE`, so the helper posts the No command instead.
    fn approval_message_box(title: &str, body: &str) -> ApprovalOutcome {
        let caption = super::unique_caption(title);
        let answered = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let timer = {
            let answered = answered.clone();
            let timed_out = timed_out.clone();
            let caption = caption.clone();
            std::thread::spawn(move || {
                let limit = std::time::Duration::from_secs(APPROVAL_TIMEOUT_SECS);
                let start = std::time::Instant::now();
                while start.elapsed() < limit {
                    if answered.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                if answered.load(Ordering::SeqCst) {
                    return;
                }
                // Message boxes use the standard dialog window class.
                let class = HSTRING::from("#32770");
                let caption = HSTRING::from(caption);
                if let Ok(hwnd) = unsafe { FindWindowW(&class, &caption) } {
                    timed_out.store(true, Ordering::SeqCst);
                    let wparam = WPARAM(IDNO.0 as usize);
                    let _ = unsafe { PostMessageW(Some(hwnd), WM_COMMAND, wparam, LPARAM(0)) };
                }
            })
        };
        let answer = ask(&caption, body, MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING);
        answered.store(true, Ordering::SeqCst);
        let _ = timer.join();
        if answer == IDYES {
            ApprovalOutcome::Approved
        } else if timed_out.load(Ordering::SeqCst) {
            log::info!("approval timed out after {APPROVAL_TIMEOUT_SECS} s; denied");
            ApprovalOutcome::TimedOut
        } else {
            ApprovalOutcome::Denied
        }
    }

    /// Clicks Deny once the approval dialog has been open for the timeout.
    /// `TDN_TIMER` passes the milliseconds since the dialog was created.
    unsafe extern "system" fn approval_callback(
        hwnd: HWND,
        msg: TASKDIALOG_NOTIFICATIONS,
        wparam: WPARAM,
        _lparam: LPARAM,
        data: isize,
    ) -> HRESULT {
        if msg == TDN_TIMER && wparam.0 as u64 >= APPROVAL_TIMEOUT_SECS * 1000 {
            if data != 0 {
                let timed_out = unsafe { &*(data as *const AtomicBool) };
                timed_out.store(true, Ordering::SeqCst);
            }
            unsafe {
                let _ = SendMessageW(
                    hwnd,
                    TDM_CLICK_BUTTON.0 as u32,
                    Some(WPARAM(BRIDGE_DENY as usize)),
                    Some(LPARAM(0)),
                );
            }
        }
        HRESULT(0)
    }

    /// Confirmation dialog for the Kill Switch listing exact effects.
    /// Default button is Cancel. Pressing the hotkey/button a second time
    /// while this dialog is open bypasses confirmation immediately.
    pub fn ask_kill_switch_confirmation() -> bool {
        // Blocks AI input and screenshots while the dialog is open.
        let _modal = crate::own_ui::dialog_guard();
        let caption = HSTRING::from("Rusty Muse Kill Switch");
        let heading = HSTRING::from("Are you sure you want to trigger the Kill Switch?");
        let body = HSTRING::from(KILL_SWITCH_EFFECTS);
        let labels = [
            HSTRING::from("Cancel"),
            HSTRING::from("Stop Everything Now"),
        ];
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: BRIDGE_DENY,
                pszButtonText: PCWSTR(labels[0].as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: BRIDGE_APPROVE,
                pszButtonText: PCWSTR(labels[1].as_ptr()),
            },
        ];
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
            pszWindowTitle: PCWSTR(caption.as_ptr()),
            pszMainInstruction: PCWSTR(heading.as_ptr()),
            pszContent: PCWSTR(body.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: BRIDGE_DENY,
            ..Default::default()
        };
        let mut pressed = 0i32;
        match unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) } {
            Ok(()) => pressed == BRIDGE_APPROVE,
            Err(error) => {
                log::warn!("kill switch dialog failed, using message box fallback: {error}");
                let fallback = format!("{heading}\n\n{body}");
                ask(
                    "Rusty Muse Kill Switch",
                    &fallback,
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
                ) == IDYES
            }
        }
    }

    /// One line of information with an OK button.
    pub fn tell(title: &str, body: &str) {
        let _modal = crate::own_ui::dialog_guard();
        let _ = ask(title, body, MB_OK | MB_ICONINFORMATION);
    }

    /// Offered when the webview process dies under the window.
    pub fn ask_reload() -> bool {
        let _modal = crate::own_ui::dialog_guard();
        ask(
            "Rusty Muse",
            "The page stopped responding. Reload it now?",
            MB_OKCANCEL | MB_ICONWARNING,
        ) == IDOK
    }

    const RETRY: i32 = 1004;
    const CLOSE: i32 = 1005;
    const HIDE: i32 = 1006;

    /// Retry or Close for a manual check that could not reach the release server.
    /// Closing the dialog counts as Close.
    pub fn ask_retry(title: &str, body: &str) -> bool {
        let _modal = crate::own_ui::dialog_guard();
        let caption = HSTRING::from(title);
        let text = HSTRING::from(body);
        let labels = [HSTRING::from("Retry"), HSTRING::from("Close")];
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: RETRY,
                pszButtonText: PCWSTR(labels[0].as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: CLOSE,
                pszButtonText: PCWSTR(labels[1].as_ptr()),
            },
        ];
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
            pszWindowTitle: PCWSTR(caption.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: CLOSE,
            ..Default::default()
        };
        let mut pressed = 0;
        match unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) } {
            Ok(()) => pressed == RETRY,
            Err(error) => {
                log::warn!("the retry dialog could not be shown: {error}");
                ask(title, body, MB_RETRYCANCEL | MB_ICONWARNING) == IDRETRY
            }
        }
    }

    /// A marquee progress dialog for a manual check that is taking a while. It
    /// closes itself as soon as `done` is set, so the outcome dialog can follow
    /// without the two stacking. Closing it by hand leaves the check running.
    pub fn checking(title: &str, heading: &str, body: &str, done: &Arc<AtomicBool>) {
        let _modal = crate::own_ui::dialog_guard();
        let caption = HSTRING::from(title);
        let heading = HSTRING::from(heading);
        let text = HSTRING::from(body);
        let labels = [HSTRING::from("Hide")];
        let buttons = [TASKDIALOG_BUTTON {
            nButtonID: HIDE,
            pszButtonText: PCWSTR(labels[0].as_ptr()),
        }];
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION
                | TDF_POSITION_RELATIVE_TO_WINDOW
                | TDF_CALLBACK_TIMER
                | TDF_SHOW_MARQUEE_PROGRESS_BAR,
            pszWindowTitle: PCWSTR(caption.as_ptr()),
            pszMainInstruction: PCWSTR(heading.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: HIDE,
            pfCallback: Some(checking_callback),
            lpCallbackData: Arc::as_ptr(done) as isize,
            ..Default::default()
        };
        let mut pressed = 0;
        match unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) } {
            Ok(()) => {}
            Err(error) => log::warn!("the checking dialog could not be shown: {error}"),
        }
        if pressed == HIDE {
            log::info!("the checking dialog was hidden by hand, the check runs on");
        }
    }

    unsafe extern "system" fn checking_callback(
        hwnd: HWND,
        msg: TASKDIALOG_NOTIFICATIONS,
        _wparam: WPARAM,
        _lparam: LPARAM,
        data: isize,
    ) -> HRESULT {
        if msg == TDN_CREATED {
            unsafe {
                let _ = SendMessageW(
                    hwnd,
                    TDM_SET_PROGRESS_BAR_MARQUEE.0 as u32,
                    Some(WPARAM(1)),
                    Some(LPARAM(0)),
                );
            }
        } else if msg == TDN_TIMER && data_is_done(data) {
            unsafe {
                let _ = SendMessageW(
                    hwnd,
                    TDM_CLICK_BUTTON.0 as u32,
                    Some(WPARAM(HIDE as usize)),
                    Some(LPARAM(0)),
                );
            }
        }
        HRESULT(0)
    }

    fn data_is_done(data: isize) -> bool {
        if data == 0 {
            return false;
        }
        let done = unsafe { &*(data as *const AtomicBool) };
        done.load(Ordering::SeqCst)
    }

    const OPEN_FOLDER: i32 = 1007;
    const DOWNLOAD_CLOSE: i32 = 1008;

    /// The answer for a pressed button. Anything but Open folder, a cancelled
    /// dialog included, counts as Close.
    fn download_answer(pressed: i32) -> DownloadAnswer {
        match pressed {
            OPEN_FOLDER => DownloadAnswer::OpenFolder,
            _ => DownloadAnswer::Close,
        }
    }

    /// Says a download finished, naming the file, with Open folder and Close.
    /// The toast depends on an app identity that an upgraded install may be
    /// missing, so this dialog is the report that always arrives, even with Rusty Muse
    /// in the tray. None means one dialog is already open and nothing was shown.
    pub fn download_complete(file_name: &str, folder: &str) -> Option<DownloadAnswer> {
        static OPEN: AtomicBool = AtomicBool::new(false);
        if OPEN.swap(true, Ordering::SeqCst) {
            return None;
        }
        let _modal = crate::own_ui::dialog_guard();
        let answer = download_complete_inner(file_name, folder);
        OPEN.store(false, Ordering::SeqCst);
        log::info!("download dialog: {file_name}: {answer:?}");
        Some(answer)
    }

    fn download_complete_inner(file_name: &str, folder: &str) -> DownloadAnswer {
        let caption = HSTRING::from("Rusty Muse");
        let heading = HSTRING::from("Download complete");
        let body = HSTRING::from(format!("{file_name} has finished downloading to {folder}."));
        let labels = [HSTRING::from("Open folder"), HSTRING::from("Close")];
        let buttons = [
            TASKDIALOG_BUTTON {
                nButtonID: OPEN_FOLDER,
                pszButtonText: PCWSTR(labels[0].as_ptr()),
            },
            TASKDIALOG_BUTTON {
                nButtonID: DOWNLOAD_CLOSE,
                pszButtonText: PCWSTR(labels[1].as_ptr()),
            },
        ];
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
            pszWindowTitle: PCWSTR(caption.as_ptr()),
            pszMainInstruction: PCWSTR(heading.as_ptr()),
            pszContent: PCWSTR(body.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: OPEN_FOLDER,
            ..Default::default()
        };
        let mut pressed = 0i32;
        let shown =
            unsafe { TaskDialogIndirect(&config, Some(&mut pressed as *mut i32), None, None) };
        match shown {
            Ok(()) => download_answer(pressed),
            Err(error) => {
                log::warn!("the download dialog could not be shown: {error}");
                let question = format!("{file_name} has finished downloading.\n\nOpen the folder?");
                if ask("Rusty Muse", &question, MB_YESNO | MB_ICONINFORMATION) == IDYES {
                    DownloadAnswer::OpenFolder
                } else {
                    DownloadAnswer::Close
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The id Windows reports when the dialog is closed with the X or Esc.
        const IDCANCEL_ID: i32 = 2;

        #[test]
        fn the_download_dialog_maps_its_buttons() {
            assert_eq!(download_answer(OPEN_FOLDER), DownloadAnswer::OpenFolder);
            assert_eq!(download_answer(DOWNLOAD_CLOSE), DownloadAnswer::Close);
        }

        #[test]
        fn an_unknown_or_cancelled_download_dialog_counts_as_close() {
            assert_eq!(download_answer(IDCANCEL_ID), DownloadAnswer::Close);
            assert_eq!(download_answer(0), DownloadAnswer::Close);
        }
    }
}

#[cfg(windows)]
pub use windows_impl::{
    ask_bridge_approval, ask_install_update, ask_kill_switch_confirmation, ask_reload, ask_retry,
    checking, download_complete, tell,
};

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    use gtk::prelude::*;

    use super::{
        ApprovalOutcome, Choice, DownloadAnswer, LinuxRecoveryChoice, APPROVAL_TIMEOUT_SECS,
        KILL_SWITCH_EFFECTS,
    };

    /// Runs the work on the GTK main loop and waits for its answer. A dialog
    /// created on a worker thread would not be safe to touch GTK, and the
    /// prompts are raised from the updater and download threads as well as the
    /// window thread. When the caller is already the main loop owner the work
    /// runs straight away.
    fn on_main<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        if gtk::glib::MainContext::default().is_owner() {
            return Some(work());
        }
        let (tx, rx) = mpsc::channel();
        gtk::glib::MainContext::default().invoke(move || {
            let _ = tx.send(work());
        });
        rx.recv().ok()
    }

    fn escape(text: &str) -> String {
        gtk::glib::markup_escape_text(text).to_string()
    }

    /// A modal dialog with a bold heading, a wrapped body and the given
    /// buttons. Each button answers with its own id so closing the window or
    /// pressing Esc (which answers with a GTK standard value) is easy to tell
    /// apart from a real choice.
    fn build(
        title: &str,
        heading: &str,
        body: &str,
        buttons: &[(&str, i32)],
        default: i32,
    ) -> gtk::Dialog {
        let dialog = gtk::Dialog::new();
        dialog.set_title(title);
        dialog.set_modal(true);
        dialog.set_resizable(false);
        for (label, id) in buttons {
            dialog.add_button(label, gtk::ResponseType::Other((*id) as u16));
        }
        dialog.set_default_response(gtk::ResponseType::Other(default as u16));

        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.set_border_width(18);
        content.set_spacing(10);

        let heading_label = gtk::Label::new(None);
        heading_label.set_markup(&format!("<b><big>{}</big></b>", escape(heading)));
        heading_label.set_halign(gtk::Align::Start);
        heading_label.set_line_wrap(true);
        heading_label.set_max_width_chars(56);
        heading_label.set_xalign(0.0);
        content.pack_start(&heading_label, false, false, 0);

        if !body.is_empty() {
            let body_label = gtk::Label::new(Some(body));
            body_label.set_halign(gtk::Align::Start);
            body_label.set_line_wrap(true);
            body_label.set_max_width_chars(64);
            body_label.set_xalign(0.0);
            body_label.set_selectable(false);
            content.pack_start(&body_label, false, false, 0);
        }

        if let Ok(area) = dialog.content_area().downcast::<gtk::Box>() {
            area.set_spacing(10);
            area.pack_start(&content, true, true, 0);
        }
        dialog
    }

    /// Shows the dialog on the main loop and blocks until a button is pressed,
    /// the window is closed, or (when `done` is given) the check finished.
    fn run(dialog: gtk::Dialog, done: Option<Arc<AtomicBool>>) -> gtk::ResponseType {
        let answer: Arc<Mutex<Option<gtk::ResponseType>>> = Arc::new(Mutex::new(None));
        let main_loop = gtk::glib::MainLoop::new(None, false);
        {
            let answer = answer.clone();
            let main_loop = main_loop.clone();
            dialog.connect_response(move |dialog, response| {
                if let Ok(mut slot) = answer.lock() {
                    *slot = Some(response);
                }
                dialog.hide();
                main_loop.quit();
            });
        }
        let timeout_removed = Arc::new(AtomicBool::new(false));
        let poll = done.map(|done| {
            let dialog = dialog.clone();
            let removed = timeout_removed.clone();
            gtk::glib::timeout_add_local(Duration::from_millis(200), move || {
                if done.load(Ordering::SeqCst) {
                    removed.store(true, Ordering::SeqCst);
                    dialog.response(gtk::ResponseType::Accept);
                    gtk::glib::ControlFlow::Break
                } else {
                    gtk::glib::ControlFlow::Continue
                }
            })
        });
        dialog.show_all();
        main_loop.run();
        if let Some(source) = poll {
            if !timeout_removed.load(Ordering::SeqCst) {
                source.remove();
            }
        }
        dialog.hide();
        unsafe {
            dialog.destroy();
        }
        answer
            .lock()
            .ok()
            .and_then(|slot| *slot)
            .unwrap_or(gtk::ResponseType::DeleteEvent)
    }

    fn other(id: i32) -> gtk::ResponseType {
        gtk::ResponseType::Other(id as u16)
    }

    /// Update now, Later, or read the release notes. Closing the dialog counts
    /// as Later.
    pub fn ask_install_update(version: &str, notes: &str) -> Choice {
        let _modal = crate::own_ui::dialog_guard();
        let heading = format!("Rusty Muse {version} is ready to install");
        let body = notes.trim().to_string();
        on_main(move || {
            let dialog = build(
                "Rusty Muse update",
                &heading,
                &body,
                &[("Update now", 1), ("Later", 2), ("View release notes", 3)],
                1,
            );
            match run(dialog, None) {
                response if response == other(1) => Choice::Install,
                response if response == other(3) => Choice::Notes,
                _ => Choice::Later,
            }
        })
        .unwrap_or(Choice::Later)
    }

    /// Manual update notice for Linux `.deb` installs (no self-overwrite).
    /// Returns `true` when the user chooses to open the release download page.
    pub fn ask_manual_update(version: &str, notes: &str) -> bool {
        let _modal = crate::own_ui::dialog_guard();
        let heading = format!("Rusty Muse {version} is available");
        let extra = "This copy was installed from a .deb package, so updates are downloaded and installed manually.";
        let body = if notes.trim().is_empty() {
            extra.to_string()
        } else {
            format!("{extra}\n\n{}", notes.trim())
        };
        on_main(move || {
            let dialog = build(
                "Rusty Muse update",
                &heading,
                &body,
                &[("Download / Release notes", 1), ("Later", 2)],
                1,
            );
            run(dialog, None) == other(1)
        })
        .unwrap_or(false)
    }

    /// Native approval dialog for file writes and computer-use actions.
    /// Default button is ALWAYS Deny so Enter or closing rejects safely.
    pub fn ask_bridge_approval(title: &str, heading: &str, detail: &str) -> ApprovalOutcome {
        // Atomically claim the sole modal slot (A11-02); blocks AI input and
        // screenshots while the dialog is open and refuses concurrent bursts.
        let Some(_modal) = crate::own_ui::try_dialog_guard() else {
            return ApprovalOutcome::Busy;
        };
        let title = title.to_string();
        let heading = heading.to_string();
        let detail = detail.to_string();
        on_main(move || {
            let dialog = build(&title, &heading, &detail, &[("Deny", 1), ("Approve", 2)], 1);
            let timed_out = Arc::new(AtomicBool::new(false));
            let limit = Duration::from_secs(APPROVAL_TIMEOUT_SECS);
            let timer = {
                let dialog = dialog.clone();
                let timed_out = timed_out.clone();
                gtk::glib::timeout_add_local_once(limit, move || {
                    timed_out.store(true, Ordering::SeqCst);
                    dialog.response(other(1));
                })
            };
            let approved = run(dialog, None) == other(2);
            if timed_out.load(Ordering::SeqCst) {
                log::info!("approval timed out after {APPROVAL_TIMEOUT_SECS} s; denied");
                ApprovalOutcome::TimedOut
            } else {
                // The timer has not fired, so it is still registered.
                timer.remove();
                if approved {
                    ApprovalOutcome::Approved
                } else {
                    ApprovalOutcome::Denied
                }
            }
        })
        .unwrap_or(ApprovalOutcome::Denied)
    }

    /// Confirmation dialog for the Kill Switch listing exact effects.
    pub fn ask_kill_switch_confirmation() -> bool {
        // Blocks AI input and screenshots while the dialog is open.
        let _modal = crate::own_ui::dialog_guard();
        on_main(move || {
            let dialog = build(
                "Rusty Muse Kill Switch",
                "Are you sure you want to trigger the Kill Switch?",
                KILL_SWITCH_EFFECTS,
                &[("Cancel", 1), ("Stop Everything Now", 2)],
                1,
            );
            run(dialog, None) == other(2)
        })
        .unwrap_or(false)
    }

    /// One line of information with an OK button.
    pub fn tell(title: &str, body: &str) {
        let _modal = crate::own_ui::dialog_guard();
        let title = title.to_string();
        let body = body.to_string();
        let _ = on_main(move || {
            let dialog = build(&title, &title, &body, &[("OK", 1)], 1);
            let _ = run(dialog, None);
        });
    }

    /// Offered when the webview process dies under the window.
    // The only caller is the WebView2 process-failed hook, which is Windows only.
    #[allow(dead_code)]
    pub fn ask_reload() -> bool {
        let _modal = crate::own_ui::dialog_guard();
        on_main(|| {
            let dialog = build(
                "Rusty Muse",
                "The page stopped responding",
                "Reload it now?",
                &[("Reload", 1), ("Cancel", 2)],
                1,
            );
            run(dialog, None) == other(1)
        })
        .unwrap_or(false)
    }

    /// Retry or Close for a manual check that could not reach the release
    /// server. Closing the dialog counts as Close.
    pub fn ask_retry(title: &str, body: &str) -> bool {
        let _modal = crate::own_ui::dialog_guard();
        let title = title.to_string();
        let body = body.to_string();
        on_main(move || {
            let dialog = build(&title, &title, &body, &[("Retry", 1), ("Close", 2)], 2);
            run(dialog, None) == other(1)
        })
        .unwrap_or(false)
    }

    /// A progress dialog for a manual check that is taking a while. It closes
    /// itself as soon as `done` is set, so the outcome dialog can follow
    /// without the two stacking. Closing or hiding it leaves the check running.
    pub fn checking(title: &str, heading: &str, body: &str, done: &Arc<AtomicBool>) {
        let _modal = crate::own_ui::dialog_guard();
        let title = title.to_string();
        let heading = heading.to_string();
        let body = body.to_string();
        let done = done.clone();
        let _ = on_main(move || {
            let dialog = build(&title, &heading, &body, &[("Hide", 1)], 1);
            let response = run(dialog, Some(done));
            if response == other(1) {
                log::info!("the checking dialog was hidden by hand, the check runs on");
            }
        });
    }

    /// Native GTK3 recovery dialog shown when WebKitGTK's web process enters a
    /// reset loop. Built with pure GTK widgets (no WebKit) so it stays legible
    /// even when the webview cannot render.
    pub fn ask_linux_recovery(detail: &str, already_safe_mode: bool) -> LinuxRecoveryChoice {
        let _modal = crate::own_ui::dialog_guard();
        let detail = detail.to_string();
        on_main(move || {
            let heading = if already_safe_mode {
                "Display reset loop stopped (Safe Mode active)"
            } else {
                "Display reset loop stopped"
            };
            let buttons: &[(&str, i32)] = if already_safe_mode {
                &[("Retry", 2), ("Save log for support", 3), ("Quit", 4)]
            } else {
                &[
                    ("Relaunch in Safe Mode", 1),
                    ("Retry", 2),
                    ("Save log for support", 3),
                    ("Quit", 4),
                ]
            };
            let default_id = if already_safe_mode { 3 } else { 1 };
            let dialog = build("Rusty Muse recovery", heading, &detail, buttons, default_id);
            match run(dialog, None) {
                response if response == other(1) && !already_safe_mode => {
                    LinuxRecoveryChoice::RelaunchSafeMode
                }
                response if response == other(2) => LinuxRecoveryChoice::Retry,
                response if response == other(3) => LinuxRecoveryChoice::SaveLog,
                _ => LinuxRecoveryChoice::Quit,
            }
        })
        .unwrap_or(LinuxRecoveryChoice::Quit)
    }

    /// Says a download finished, naming the file, with Open folder and Close.
    /// None means one dialog is already open and nothing was shown.
    pub fn download_complete(file_name: &str, folder: &str) -> Option<DownloadAnswer> {
        static OPEN: AtomicBool = AtomicBool::new(false);
        if OPEN.swap(true, Ordering::SeqCst) {
            return None;
        }
        let _modal = crate::own_ui::dialog_guard();
        let name = file_name.to_string();
        let folder_text = folder.to_string();
        let body = format!("{name} has finished downloading to {folder_text}.");
        let answer = on_main(move || {
            let dialog = build(
                "Rusty Muse",
                "Download complete",
                &body,
                &[("Open folder", 1), ("Close", 2)],
                2,
            );
            match run(dialog, None) {
                response if response == other(1) => DownloadAnswer::OpenFolder,
                _ => DownloadAnswer::Close,
            }
        })
        .unwrap_or(DownloadAnswer::Close);
        OPEN.store(false, Ordering::SeqCst);
        log::info!("download dialog: {file_name}: {answer:?}");
        Some(answer)
    }
}

#[cfg(target_os = "linux")]
pub use linux_impl::{
    ask_bridge_approval, ask_install_update, ask_kill_switch_confirmation, ask_linux_recovery,
    ask_manual_update, ask_retry, checking, download_complete, tell,
};

#[cfg(test)]
mod tests {
    use super::{approval_audit_reason, unique_caption, ApprovalOutcome, KILL_SWITCH_EFFECTS};

    // M-02: two open approval boxes must not share a caption.
    /// **Validates: Requirements 2.1**
    #[test]
    fn two_approval_captions_differ_and_keep_the_base() {
        let base = "Rusty Muse computer use approval";
        let first = unique_caption(base);
        let second = unique_caption(base);
        assert!(first.starts_with(base), "{first}");
        assert!(second.starts_with(base), "{second}");
        assert_ne!(first, second);
    }

    // N-13: a timed out approval is audited as a timeout, not as a denial.
    /// **Validates: Requirements 9.1, 9.3**
    #[test]
    fn a_timed_out_approval_has_its_own_audit_reason() {
        assert_eq!(
            approval_audit_reason(ApprovalOutcome::TimedOut),
            "approval timed out after 120 s"
        );
        assert_eq!(
            approval_audit_reason(ApprovalOutcome::Denied),
            "user denied approval dialog"
        );
        assert_eq!(
            approval_audit_reason(ApprovalOutcome::Busy),
            "approval refused while another approval or kill switch dialog is already open"
        );
        assert_eq!(approval_audit_reason(ApprovalOutcome::Approved), "approved");
    }

    // A-05: the confirmation must not promise that elevated processes stop.
    /// **Validates: Requirements 7.6**
    #[test]
    fn kill_switch_text_states_its_limits() {
        assert!(KILL_SWITCH_EFFECTS.contains("administrator or root rights may survive"));
        assert!(KILL_SWITCH_EFFECTS.contains("Stops the processes Rusty Muse started for"));
        assert!(KILL_SWITCH_EFFECTS.contains("and the child processes it can still find"));
        assert!(!KILL_SWITCH_EFFECTS.contains("Never touches other processes"));
        assert!(KILL_SWITCH_EFFECTS.contains("Cancels any approval that is still open"));
        assert!(KILL_SWITCH_EFFECTS.contains("Ctrl+Alt+Shift+K a second time"));
    }
}
