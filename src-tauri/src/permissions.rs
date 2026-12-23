//! WebView2 permission answers for muse.ai: microphone, camera and
//! notifications are allowed on `https` muse hosts only; every other kind, any
//! other origin and any unparseable request is denied explicitly, never left
//! to the browser default. Linux answers the same question in
//! `platform/linux.rs` through the WebKitGTK signal.
#![cfg(windows)]

use tauri::WebviewWindow;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
    COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
    COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
    COREWEBVIEW2_PERMISSION_STATE, COREWEBVIEW2_PERMISSION_STATE_ALLOW,
    COREWEBVIEW2_PERMISSION_STATE_DENY,
};
use webview2_com::PermissionRequestedEventHandler;

use crate::navigation::{is_muse_host, origin_label};
use crate::webview_hooks::read_wide;

/// Windows reports every WebView2 permission request here, and the decision is
/// made in Rust. The page never gets a native API to ask through.
pub fn install(window: &WebviewWindow) {
    let result = window.with_webview(|platform| {
        let controller = platform.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(core) => core,
            Err(error) => {
                log::warn!("permission handler not installed, no core webview: {error}");
                return;
            }
        };

        let handler = PermissionRequestedEventHandler::create(Box::new(|_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
            let kind_ok = unsafe { args.PermissionKind(&mut kind) }.is_ok();
            let text = read_wide(|uri| unsafe { args.Uri(uri) }).unwrap_or_default();
            if !kind_ok {
                log::warn!("permission request missing kind, denying");
                if let Err(error) = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) } {
                    log::warn!("could not deny the permission request: {error}");
                }
                return Ok(());
            }
            let url: tauri::Url = match text.parse() {
                Ok(url) => url,
                Err(_) => {
                    log::warn!("permission request had an unparseable URI, denying");
                    if let Err(error) = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) }
                    {
                        log::warn!("could not deny the permission request: {error}");
                    }
                    return Ok(());
                }
            };
            if let Some(state) = decide(kind, &url) {
                if let Err(error) = unsafe { args.SetState(state) } {
                    log::warn!("could not answer the permission request: {error}");
                }
            }
            Ok(())
        }));

        let mut token = 0i64;
        match unsafe { core.add_PermissionRequested(&handler, &mut token) } {
            Ok(()) => log::info!("permission handler installed"),
            Err(error) => log::warn!("could not install the permission handler: {error}"),
        }
    });

    if let Err(error) = result {
        log::warn!("could not reach the webview for permissions: {error}");
    }
}

/// Microphone, camera and notifications for muse.ai only. Geolocation, clipboard
/// reads and every other kind are denied, for an allowlisted page and for any
/// other, so nothing is left to the WebView2 default.
fn decide(
    kind: COREWEBVIEW2_PERMISSION_KIND,
    url: &tauri::Url,
) -> Option<COREWEBVIEW2_PERMISSION_STATE> {
    let host = url.host_str().unwrap_or_default();
    let allowed_host = url.scheme() == "https" && is_muse_host(host);

    let state = if !allowed_host {
        COREWEBVIEW2_PERMISSION_STATE_DENY
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE
        || kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA
        || kind == COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS
    {
        COREWEBVIEW2_PERMISSION_STATE_ALLOW
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION
        || kind == COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ
    {
        COREWEBVIEW2_PERMISSION_STATE_DENY
    } else {
        // Denied, not left to the WebView2 default, so the promise in
        // SECURITY.md is what the code does (D3).
        COREWEBVIEW2_PERMISSION_STATE_DENY
    };

    log::info!(
        "permission request kind={} origin={} answered with state={}",
        kind.0,
        origin_label(url),
        state.0
    );
    Some(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(kind: COREWEBVIEW2_PERMISSION_KIND, url: &tauri::Url) -> Option<i32> {
        decide(kind, url).map(|state| state.0)
    }

    #[test]
    fn microphone_and_camera_are_allowed_on_muse_ai_only() {
        let muse: tauri::Url = "https://muse.ai/chat".parse().expect("muse url");
        let partner: tauri::Url = "https://facebook.com/page".parse().expect("partner url");
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, &muse),
            Some(COREWEBVIEW2_PERMISSION_STATE_ALLOW.0)
        );
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_CAMERA, &muse),
            Some(COREWEBVIEW2_PERMISSION_STATE_ALLOW.0)
        );
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, &partner),
            Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
        );
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_CAMERA, &partner),
            Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
        );
    }

    #[test]
    fn what_muse_ai_does_not_need_is_denied() {
        let muse: tauri::Url = "https://muse.ai/chat".parse().expect("muse url");
        for kind in [
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
        ] {
            assert_eq!(
                state(kind, &muse),
                Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
            );
        }
    }

    #[test]
    fn notification_permission_is_granted_on_muse_ai_too() {
        let muse: tauri::Url = "https://muse.ai/chat".parse().expect("muse url");
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, &muse),
            Some(COREWEBVIEW2_PERMISSION_STATE_ALLOW.0)
        );
    }

    #[test]
    fn an_unknown_permission_kind_is_denied_not_left_to_the_default() {
        let muse: tauri::Url = "https://muse.ai/chat".parse().expect("muse url");
        let unknown = COREWEBVIEW2_PERMISSION_KIND(99);
        assert_eq!(
            state(unknown, &muse),
            Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
        );
    }

    #[test]
    fn plaintext_http_muse_ai_gets_no_permissions() {
        let plain: tauri::Url = "http://muse.ai/chat".parse().expect("plain muse url");
        for kind in [
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
            COREWEBVIEW2_PERMISSION_KIND_CAMERA,
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
        ] {
            assert_eq!(
                state(kind, &plain),
                Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
            );
        }
    }

    #[test]
    fn an_allowed_navigation_host_that_is_not_muse_ai_gets_nothing() {
        // facebook.com stays inside the window for sign in, but it never gets a
        // native permission from the shell.
        let partner: tauri::Url = "https://www.facebook.com/dialog".parse().expect("url");
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, &partner),
            Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
        );
        assert_eq!(
            state(COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION, &partner),
            Some(COREWEBVIEW2_PERMISSION_STATE_DENY.0)
        );
    }
}
