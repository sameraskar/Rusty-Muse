use tauri::Url;

/// The hosts that are muse.ai itself. Native permissions are granted only here,
/// never to a sign in partner that happens to be allowlisted for navigation.
pub const MUSE_HOSTS: &[&str] = &["muse.ai"];

/// Hosts allowed inside the window. The sign in flow may need one more; add it
/// narrowly here and record why in CHANGELOG.md.
pub const ALLOWED_HOSTS: &[&str] = &[
    "muse.ai",
    // Meta account sign in. facebook.com comes from the blocked origin in the
    // 0.1.0 log; meta.com and instagram.com are the account pages the same flow
    // can reach after the Facebook step. See CHANGELOG.md, 0.1.1.
    "facebook.com",
    "meta.com",
    "instagram.com",
];

pub fn is_allowed_host(host: &str) -> bool {
    host_is_in(host, ALLOWED_HOSTS)
}

/// True only for muse.ai itself, however it is prefixed or cased.
pub fn is_muse_host(host: &str) -> bool {
    host_is_in(host, MUSE_HOSTS)
}

fn host_is_in(host: &str, hosts: &[&str]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    hosts
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")))
}

pub fn is_allowed(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().map(is_allowed_host).unwrap_or_default()
}

/// The local page shown when muse.ai cannot load at all. Served by Tauri's asset
/// protocol on Windows, which is http rather than https by default. On Linux
/// Tauri serves the same file from the tauri scheme.
#[cfg(windows)]
pub const OFFLINE_PAGE: &str = "http://tauri.localhost/offline.html";
#[cfg(target_os = "linux")]
pub const OFFLINE_PAGE: &str = "tauri://localhost/offline.html";

/// The app's own pages are the one exception to the host allowlist: the offline
/// page is served from the asset protocol, and the allowlist blocked it (B4).
/// Exact string match ensures no alternate scheme, query string or fragment
/// sneaks past the check.
pub fn is_own_page(url: &Url) -> bool {
    url.as_str() == OFFLINE_PAGE
}

/// Whether a new window request is answered outside the app, in the default
/// browser. Every one is, and the URL is deliberately not consulted: taking
/// over the current window would replace the chat and the draft being typed
/// there, and that is as true for a sign in partner page as for a muse.ai link
/// (B10, 1.1.3). Sign in itself is normal navigation, which `is_allowed` keeps
/// inside the window, so only the new window path changed.
#[cfg(windows)]
pub fn new_window_opens_in_browser(_url: &Url) -> bool {
    true
}

/// Scheme and host only. Never the path, never the query, never anything typed.
pub fn origin_label(url: &Url) -> String {
    match (url.scheme(), url.host_str()) {
        (scheme, Some(host)) => format!("{scheme}://{host}"),
        (scheme, None) => scheme.to_string(),
    }
}

/// Whether the click script forwards a plain anchor click to the default
/// browser. Only a click on a muse.ai document whose target is not muse.ai
/// leaves: a partner link inside a chat (facebook.com, meta.com, instagram.com
/// and subdomains) opens in the browser instead of navigating the window in
/// place and replacing the chat and the draft being typed there (B10, 1.1.4).
/// A muse.ai anchor stays, so the app's own navigation keeps working. On any
/// other document, a sign in partner page included, the script does nothing at
/// all, so the sign in flow is untouched.
#[cfg(test)]
pub fn click_opens_in_browser(document_host: &str, anchor: &Url) -> bool {
    if !is_muse_host(document_host) {
        return false;
    }
    if !matches!(anchor.scheme(), "http" | "https") {
        return false;
    }
    !anchor.host_str().map(is_muse_host).unwrap_or(false)
}

/// How the shell answers a WebView2 process failure kind.
#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
pub enum FailureResponse {
    /// A subprocess died. The page still works; log only.
    Ignore,
    /// The whole browser process died. Only a new window brings the page back.
    Rebuild,
    /// The renderer died or hung. Offer a reload, once.
    OfferReload,
}

/// WebView2's failure kinds by number: 0 browser process exited, 1 renderer
/// exited, 2 renderer unresponsive, 3 and up subprocesses and plugins. Every
/// unknown value is treated as a subprocess, so a future kind can never stack
/// crash dialogs (B7).
#[cfg(windows)]
pub fn failure_response(kind: i32) -> FailureResponse {
    match kind {
        0 => FailureResponse::Rebuild,
        1 | 2 => FailureResponse::OfferReload,
        _ => FailureResponse::Ignore,
    }
}

/// WebView2 status values whose request never reached a server: server
/// unreachable, timeout, connection aborted, connection reset, disconnected,
/// cannot connect, host name not resolved.
#[cfg(windows)]
pub fn is_network_failure(status: i32) -> bool {
    matches!(status, 6 | 7 | 9 | 10 | 11 | 12 | 13)
}

/// The offline page is for a first load that really failed at the network. A
/// failure after a successful load, a certificate or HTTP error, and a page
/// already showing the offline view are all left alone (B5).
#[cfg(windows)]
pub fn offline_fallback_allowed(status: i32, loaded_before: bool, already_shown: bool) -> bool {
    !already_shown && !loaded_before && is_network_failure(status)
}

#[cfg(all(test, windows))]
mod failure_tests {
    use super::*;

    #[test]
    fn a_dead_browser_process_rebuilds_the_window() {
        assert_eq!(failure_response(0), FailureResponse::Rebuild);
    }

    #[test]
    fn a_dead_or_hung_renderer_offers_one_reload() {
        assert_eq!(failure_response(1), FailureResponse::OfferReload);
        assert_eq!(failure_response(2), FailureResponse::OfferReload);
    }

    #[test]
    fn subprocesses_and_unknown_kinds_only_log() {
        for kind in [3, 4, 5, 6, 7, 8, 9, 42, -1] {
            assert_eq!(failure_response(kind), FailureResponse::Ignore);
        }
    }

    #[test]
    fn the_offline_page_needs_a_network_failure_on_a_first_load() {
        for status in [6, 7, 9, 10, 11, 12, 13] {
            assert!(offline_fallback_allowed(status, false, false));
        }
        for status in [0, 1, 2, 5, 8, 14, 16] {
            assert!(!offline_fallback_allowed(status, false, false));
        }
    }

    #[test]
    fn the_offline_page_never_replaces_a_loaded_chat() {
        assert!(!offline_fallback_allowed(6, true, false));
        assert!(!offline_fallback_allowed(6, false, true));
    }
}

#[cfg(test)]
mod new_window_tests {
    use super::*;

    fn parse(text: &str) -> Url {
        Url::parse(text).expect("test url")
    }

    /// The decision the NewWindowRequested handler actually makes, in its
    /// order: the forwarding rule never consults the URL, and the scheme gate
    /// inside `open_blocked` drops what the browser cannot open. Both gates
    /// must agree with the handler for every request.
    #[cfg(windows)]
    fn new_window_request_leaves(url: &Url) -> bool {
        crate::webview_hooks::browser_can_open(url.scheme()) && new_window_opens_in_browser(url)
    }

    #[cfg(windows)]
    #[test]
    fn a_new_window_never_replaces_the_chat() {
        // Every web URL is forwarded, partner hosts, muse pages and bare
        // addresses alike: the rule does not consult the URL, so a partner
        // page can never land in the window.
        for text in [
            "https://www.facebook.com/dialog",
            "https://www.meta.com/",
            "https://www.instagram.com/p/abc",
            "https://muse.ai/watch/abc",
            "https://github.com/sameraskar/rusty-muse",
            "http://127.0.0.1:8080/",
        ] {
            assert!(
                new_window_request_leaves(&parse(text)),
                "{text} opens in the browser and the chat stays"
            );
        }
        // Non-web schemes are dropped by the scheme gate, so a `mailto:` or a
        // `file:` new window cannot take the window away either.
        for text in ["mailto:a@b.c", "file:///C:/x", "ms-settings://display"] {
            assert!(
                !new_window_request_leaves(&parse(text)),
                "{text} is dropped, not handed to the browser or the window"
            );
        }
    }

    #[test]
    fn a_sign_in_navigation_stays_inside_the_window() {
        // The other path, unchanged: a normal navigation to an allowlisted
        // partner during sign in is still answered in the window.
        for text in [
            "https://www.facebook.com/dialog/oauth",
            "https://accounts.meta.com/",
            "https://www.instagram.com/",
        ] {
            assert!(is_allowed(&parse(text)));
        }
    }

    #[test]
    fn a_partner_link_clicked_in_a_chat_leaves_for_the_browser() {
        // B10, 1.1.4: the same-window remainder. An ordinary link to a sign in
        // partner inside a chat must open the browser, never navigate the
        // window in place, which would replace the chat and the draft.
        for target in [
            "https://www.facebook.com/somepage",
            "https://facebook.com/",
            "https://accounts.meta.com/",
            "https://www.instagram.com/p/abc",
        ] {
            assert!(
                click_opens_in_browser("muse.ai", &parse(target)),
                "{target} clicked in a chat goes to the browser"
            );
        }
    }

    #[test]
    fn a_click_on_a_partner_page_never_leaves() {
        // The sign in flow runs on the partner's own page. The script does
        // nothing there, so sign in navigation is exactly what it was.
        for (document, target) in [
            ("www.facebook.com", "https://www.facebook.com/help"),
            ("accounts.meta.com", "https://www.instagram.com/"),
            ("www.instagram.com", "https://facebook.com/"),
        ] {
            assert!(
                !click_opens_in_browser(document, &parse(target)),
                "a click on {document} stays in the sign in flow"
            );
        }
    }

    #[test]
    fn a_muse_anchor_and_non_web_schemes_stay_in_the_window() {
        assert!(!click_opens_in_browser(
            "muse.ai",
            &parse("https://muse.ai/watch/abc")
        ));
        assert!(!click_opens_in_browser(
            "muse.ai",
            &parse("https://app.muse.ai/")
        ));
        assert!(!click_opens_in_browser("muse.ai", &parse("file:///C:/x")));
        assert!(!click_opens_in_browser("muse.ai", &parse("mailto:a@b.c")));
    }

    #[test]
    fn the_offline_page_is_the_only_own_page_allowed() {
        assert!(is_own_page(&parse(OFFLINE_PAGE)));
        assert!(!is_own_page(&parse("http://tauri.localhost/other.html")));
        assert!(!is_own_page(&parse(
            "https://tauri.localhost/offline.html?x=1"
        )));
        assert!(!is_own_page(&parse(&format!("{OFFLINE_PAGE}?x=1"))));
        assert!(!is_own_page(&parse(&format!("{OFFLINE_PAGE}#frag"))));
    }
}

#[cfg(test)]
mod browser_scheme_tests {
    use crate::webview_hooks::browser_can_open;

    #[test]
    fn only_web_schemes_reach_the_default_browser() {
        assert!(browser_can_open("http"));
        assert!(browser_can_open("https"));
        for scheme in ["file", "ms-settings", "javascript", "mailto", "muse"] {
            assert!(!browser_can_open(scheme));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(value: &str) -> Url {
        value.parse().expect("valid url")
    }

    #[test]
    fn muse_hosts_are_allowed() {
        assert!(is_allowed(&parse("https://muse.ai")));
        assert!(is_allowed(&parse("https://www.muse.ai/chat")));
        assert!(is_allowed(&parse("https://app.muse.ai/auth?next=/")));
        assert!(!is_allowed(&parse("http://muse.ai")));
        assert!(!is_allowed(&parse("http://facebook.com")));
    }

    #[test]
    fn lookalike_hosts_are_blocked() {
        assert!(!is_allowed(&parse("https://muse.ai.example.com")));
        assert!(!is_allowed(&parse("https://notmuse.ai")));
        assert!(!is_allowed(&parse("https://example.com/muse.ai")));
        assert!(!is_allowed(&parse("https://muse.ai.example")));
    }

    #[test]
    fn meta_sign_in_hosts_are_allowed() {
        assert!(is_allowed(&parse("https://www.facebook.com")));
        assert!(is_allowed(&parse("https://accounts.meta.com")));
        assert!(is_allowed(&parse("https://www.instagram.com")));
        assert!(is_allowed(&parse("https://facebook.com/dialog/oauth")));
    }

    #[test]
    fn meta_lookalike_hosts_are_blocked() {
        assert!(!is_allowed(&parse("https://facebook.com.example.com")));
        assert!(!is_allowed(&parse("https://notfacebook.com")));
        assert!(!is_allowed(&parse("https://meta.com.example.com")));
        assert!(!is_allowed(&parse("https://notinstagram.com")));
    }

    #[test]
    fn non_web_schemes_are_blocked() {
        assert!(!is_allowed(&parse("file:///C:/Windows/System32/cmd.exe")));
        assert!(!is_allowed(&parse("ms-settings:privacy")));
    }

    #[test]
    fn logged_origin_never_contains_a_path_or_query() {
        let url = parse("https://accounts.example.com/signin?email=samer%40example.com");
        assert_eq!(origin_label(&url), "https://accounts.example.com");
        let url = parse("https://muse.ai/chat?draft=secret");
        assert_eq!(origin_label(&url), "https://muse.ai");
    }
}
