# Security

Rusty Muse is an unofficial, MIT licensed project. It is not made by, endorsed by or
connected to muse.ai or Meta.

## Reporting a security issue

Open an issue at
https://github.com/sameraskar/rusty-muse/issues and say in the title
that it is a security report. If the details would put other users at risk,
describe the impact first and leave out the step-by-step exploit until a fix is
planned. There is no bug bounty and no guaranteed response time.

Never paste a password, a session cookie or a token into an issue. The log tail
is useful, but read it first and remove anything personal.

## What the app does with your data

- No telemetry, no analytics, no crash reporting service. A panic is written to
  the local log only.
- The only network requests Rusty Muse makes on its own are update checks against
  `https://github.com/sameraskar/rusty-muse/releases`, once shortly
  after startup and then at most once every 24 hours, and only when automatic
  update checks are on. Nothing about you is sent: the request carries no
  identifiers, and the response is a public release manifest.
- Nothing else is sent anywhere except what muse.ai itself loads in the window.
- No native API is exposed to the page. The page is muse.ai in the system
  WebView2 runtime and cannot call into the Rust side. Update checks, the support
  log and every tray action run in the shell, so a compromised page cannot reach
  the updater.
- Native permissions are narrower than the navigation allowlist. Microphone,
  camera and site notifications are granted to `https://muse.ai` (and
  subdomains) only on both Windows (WebView2) and Linux (WebKitGTK). The
  allowlist explains the notification: muse.ai shows in-page notices through
  the OS notification channel. `facebook.com`, `meta.com` and `instagram.com`
  stay inside the window for sign in and receive no native permission of any
  kind. Plaintext `http://` is blocked from the navigation allowlist and
  permissions. Every other permission kind, including geolocation and clipboard
  reads, and any unparseable permission URI, is denied explicitly rather than
  left at the runtime default.
- New-window requests on Windows require a user-initiated gesture and are
  rate-limited (along with a 2-second exact-URI dedupe) before opening the
  default browser.
- The one script this project adds does one thing: a capture-phase click listener
  that, on muse.ai documents only, forwards a click on an http(s) link to any
  host outside muse.ai to your default browser with `window.open`. It reads no
  page content, changes no DOM and sends nothing else. Its host list is
  generated from the Rust constant `MUSE_HOSTS`; the navigation check uses
  `ALLOWED_HOSTS`. A test checks the Rust mirror of the click rule, not the
  JavaScript itself. Tauri itself injects its own
  bootstrap into every WebView it creates; that code belongs to Tauri, not to
  Rusty Muse.
- Log redaction masks URL paths, query strings, fragments, emails, long
  alphanumeric secrets, Windows profile user names (including spaces), and
  Linux `/home/<user>` paths before lines reach disk.
- Updates are only installed when the signature on the installer matches the
  public key compiled into the app (`plugins.updater.pubkey` in
  `src-tauri/tauri.conf.json`). A tampered installer is refused before anything
  runs. The update manifest itself is not signed: tampering with it can only
  point the app at a file signed with the project key, which may be an older
  release.
  The manifest URL is a GitHub release asset, so
  the request does follow GitHub's redirect to its download host; the signature,
  not a redirect check, is what protects the update. The private key exists only
  as a GitHub Actions secret and is never written into the repository or the
  installer.
- **Windows local data**: the WebView2 profile (your muse.ai session), the
  config file, the log and any support zip you ask for live under
  `%LOCALAPPDATA%\com.samer.musewrapper`. Outside that folder Rusty Muse writes
  two things: its app identity key under
  `HKCU\Software\Classes\AppUserModelId\com.samer.musewrapper`, which Windows
  needs before it will show a notification from an unsigned per-user install, and
  when **Start with Windows** is ticked, a `Run` entry under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. Untick the option and the
  `Run` entry is removed.
- **Linux local data**: config and logs live under
  `~/.config/com.samer.musewrapper/` (`config.json` and `logs/`), and the
  WebKitGTK profile lives under `~/.local/share/com.samer.musewrapper/`
  (`webkit-profile`, plus `webkit-profile-gpu-off` when GPU acceleration is
  turned off). When **Start with desktop** is ticked, an XDG autostart `.desktop`
  entry is written under `~/.config/autostart/` and removed when unticked.
