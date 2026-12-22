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
- No native API is exposed to the remote `muse.ai` page. The `main` window
  keeps `permissions: []` in `src-tauri/capabilities/default.json` and cannot
  call into the Rust side. Update checks, the support log, every tray action,
  and the optional local bridges run in the shell, so a compromised page cannot
  reach them.
- **Rusty Options** runs in a separate local window (`label = "options"`) with
  its own capability manifest (`src-tauri/capabilities/options.json`), a strict
  CSP (`default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline';
  img-src 'self' data:; connect-src 'none'`), no click-forwarding script, no
  external navigation, and is destroyed on close. Every Options command checks
  that the caller window label is `"options"`.
- **Optional local MCP bridges (disabled by default)**: file access and
  computer use are both `off` by default, never prompt on their own, and bind
  zero TCP listeners until explicitly enabled (and, for file access, at least
  one folder is granted). When active, the Streamable HTTP server binds
  `127.0.0.1:<port>/mcp` only (default `38451`), validates loopback `Host`
  headers against DNS rebinding, and checks a per-session 256-bit CSPRNG bearer
  token in constant time.
  - File access denies filesystem/home roots, Rusty Muse app directories
    (including the optional `tunnel/` binary directory), system, credential
    and browser profile folders; rejects symlinks, junctions/reparse points,
    `..` traversal, UNC/device prefixes, ADS, NUL and dotfiles; enforces 1 MB
    and 30 req/min limits; and requires a native approval dialog (default
    **Deny**) for every write, with canonical confinement re-verified right
    after approval and before writing to block TOCTOU swaps.
  - The MCP HTTP server binds `127.0.0.1` only, rejects any `Origin` header
    (`403`), validates loopback or tunnel `Host` headers (tunnel `Host` is
    accepted ONLY with a valid 256-bit bearer token checked in constant time),
    sends a separate 128-bit `Mcp-Session-Id` header, handles up to 16
    concurrent connections, and logs rejection reasons without tokens or
    request bodies.
  - **Built-in Cloudflare quick tunnel (optional, disabled by default)**:
    downloads official pinned `cloudflared 2026.12.2` only when enabled in
    **Rusty Options**, verifies exact byte size and a pure-Rust FIPS 180-4
    SHA-256 digest before installing or executing, runs with
    `--http-host-header 127.0.0.1:<port>`, passes the bearer token to its
    `curl --config -` health check via stdin only (never argv, temp files or
    logs), and stops immediately on kill switch, bridge disable or quit.
  - Computer use refuses elevated or root windows (fail closed), defaults every
    action approval dialog to **Deny** (except foreground apps listed in
    `allowed_apps` under `trusted_allowlist`), enforces 30 req/min limits,
    refuses synthetic input and capture on Wayland with explicit errors, and
    never logs typed text or screenshot bytes.
  - The kill switch stops both bridges immediately from the tray menu, **Rusty
    Options**, or the dynamic global hotkey `Ctrl+Alt+Shift+K` (registered only
    while the MCP server is running).
  - The append-only audit log records timestamp, bridge, action, decision,
    sanitized target and reason, never file contents, typed text or images.
- Update channel switching uses `latest.json` for `stable` (untouched) and
  `beta-latest.json` on the rolling `beta-channel` prerelease for `beta`. Both
  verify installer signatures against `plugins.updater.pubkey` and enforce
  forward-only SemVer (no automatic downgrades). Linux `.deb` installs cannot
  self-install and only show a manual download notice; AppImage installs update
  in place only when `APPIMAGE` is set.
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
