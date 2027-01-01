# Rusty Muse

**Unofficial.** Rusty Muse is an unofficial open source wrapper for
[muse.ai](https://muse.ai). It is not made by, endorsed by or affiliated with
muse.ai or Meta.

An official Muse app for Windows is available on the
[Microsoft Store](https://apps.microsoft.com/detail/9ppfk9b2fp5m). Rusty Muse is a
separate, independent project with its own focus:

- **Privacy focused.** No telemetry, no analytics, no accounts. You sign in on
  muse.ai itself, inside the window, and the app never sees the password. The
  WebView2 profile in your AppData holds the session cookie, as a browser
  profile would. Rusty Muse makes these network requests on its own, and no
  others:
  - The update check against this project's GitHub releases (`latest.json` on
    the `stable` channel, `beta-latest.json` on the `beta` channel), once shortly
    after startup and then at most once every 24 hours; a failed check waits six
    hours before trying again.
  - Only when you explicitly choose **Connect once with the cloud** in **Rusty
    Options** and submit an early-tester access code: a setup request to
    `https://provision.inventads.com/v1/provision` sending only a persistent
    random per-install `install_id` UUID and your access code, to assign your
    install its own permanent subdomain and connection token.
  - Only while an optional remote connection is turned on: the one-time
    download of the pinned `cloudflared` helper from github.com, a
    DNS-over-HTTPS query to `1.1.1.1` when the local resolver does not know the
    address yet, the health check to your connection URL
    (`https://<hostname>/mcp` for a permanent connection or `trycloudflare.com`
    for a private quick connection), and `cloudflared` itself, which connects
    to Cloudflare. While turned on, the connection starts again at every launch.
- **Rust based.** Built with Rust, Tauri v2 and the WebView2 runtime that
  Windows already ships, so there is no bundled Chromium.
- **Light.** The installer is about 3 MB. With **Enable destroy** ticked, the
  hidden app falls to a shell of about 7.4 MB.
- **Fewer permissions.** By default the page gets no access to your local
  files and no control of your PC. Nothing is asked beyond sign-in; on
  `https://muse.ai` specifically, microphone, camera and site notifications are
  granted so voice dictation, video and in-page notices work without repeated
  prompts, while geolocation, clipboard reads and all other permissions are
  explicitly denied. Partner sign-in hosts receive no permissions. A download
  you start yourself is saved to your Downloads folder. Optional,
  disabled-by-default local MCP bridges for scoped file access and computer use
  are available in **Rusty Options** on beta builds.
- **Desktop extras.** Tray resident, transparent animated Bauhaus RM tray and
  taskbar icon (2200 ms startup morph, tray hover replay with 60-second rest,
  hourly morph, plus a toggle in **Rusty Options** and OS reduced-motion
  support), `Ctrl+Alt+M` to summon, a screenshot shortcut straight to the
  clipboard, downloads, and zoom that persists across restarts.

### Companion use

Rusty Muse and the official Muse app show the same account and the same
chats. Keep the official app running minimized for paired computer use and
file access, and use Rusty Muse as the light everyday window. A request you
type in Rusty Muse reaches the same Muse, which can act on your PC through the
official app while that app stays running and signed in. Rusty Muse itself
asks for no file access and no PC control.

### Enable destroy

**Enable destroy** is off by default, for new installs and for upgraders. Left
off, nothing is destroyed: while Rusty Muse sits in the tray the page keeps your
chat, your draft and any attachment, and **Destroy now** in the tray menu is
greyed out. Tick it if you want the 7.4 MB shell instead: after the hidden
threshold the WebView is destroyed and only the Rust shell and the tray icon
remain. A summon then reloads the last chat, signed in, but the draft is gone.

### Links and sign-in

Partner links open in your default browser and leave the chat untouched.
Sign-in (email, confirmation code, authenticator) stays inside the app.

The page itself is untouched: there is no native API for the page and no
script that reads or rewrites the site. One exception, approved by the project
owner on 2026-12-11: a single capture-phase click listener that forwards outside
links to your browser when the site's own script swallows the click. It reads
nothing, writes nothing and sends nothing except that one `window.open`. It is
described under External links.

### Optional local file access and computer use (beta, disabled by default)

On `1.2.0-beta.4` and later beta builds, **Rusty Options** offers two optional
local MCP bridges, both **off by default**:

- **File access** (`off`, `read_only`, `read_write_ask`): native folder picker
  only, scoped grants, system/secret/credential/app-dir denylist, traversal,
  UNC, ADS and NUL rejection. Allowed-maximum defaults: approval `Allow`,
  generic dotfiles shown (secrets always blocked), in-grant symlinks allowed
  (canonical target verified strictly inside the grant), chunked read/write
  (`offset`, `limit`, `total`, `next_offset`, `eof`), 25 MB file cap, 5 MB
  chunk cap, and binary base64 round-trip. Users can tighten back to `Ask`,
  hide dotfiles or symlinks, or lower limits in **Rusty Options**.
- **Computer use** (`off`, `observe_only`, `ask_every_action`,
  `trusted_allowlist`, `trusted_chat`): screenshot, mouse, keyboard and
  `computer_run_command` tools. **Trusted chat** supports `30m`, `2h` or
  `forever` expiry (until revoke, kill switch, or the level leaving Trusted
  chat), separate capability tokens for side chats, a user-managed app denylist
  (empty by default; no invented automatic denylist), and **Elevated policy**
  (`Ask` default, `Always allow`, `Always refuse`). On X11, text typing
  resolves printable ASCII and Latin-1 characters through the active XKB
  keyboard group with Shift/AltGr, falling back to `Ctrl+Shift+U` hex input
  for other Unicode characters; Wayland returns explicit restriction errors.

**Trusted chat capability tokens.** A side-chat token skips approval only
while the computer use level is `trusted_chat`. Changing the level away from
`trusted_chat` deletes every side-chat token and writes one `drop_trusted_chats`
audit line with the count, so any request using a deleted token receives HTTP
`401 Unauthorized`. While `trusted_chat` is active and not in cooldown, a
side-chat token also authorizes the file access tools; during the 30-minute
kill-switch cooldown, side-chat tokens are rejected with `401` even for file
tools while the main bearer token remains valid.

**Approvals.** An approval dialog left unanswered for 120 seconds closes
itself as Deny and is audited. The `computer_run_command` approval shows the
command, every argument (each cut at 200 characters, 2000 in total) and the
working directory; the audit log keeps the arguments out. A command whose
name is `pkexec`, `sudo`, `su`, `doas`, `runas` or `gsudo`, or whose
arguments ask for `-Verb RunAs`, is treated as elevated whatever the
`elevated` argument says, and a command whose name is in the denylist is
refused. An elevated Windows command runs with the arguments you approved
only for programs that split their command line with the Windows C runtime
rules; on Windows, an elevated `.bat` or `.cmd` target is refused when an
argument contains a cmd metacharacter (`& | < > ^ % ! " ( )`), an
extensionless target is resolved through `cwd`, `PATH` and `PATHEXT`
(allowing only resolved `.exe`/`.com` binaries and failing closed otherwise),
and Windows drive-relative commands (`C:tool`, `\tool`) fail closed and
never bypass `denied_apps` or `implies_elevation`.
Non-Windows targets are not subject to `cmd.exe` reparsing. Each fallback
approval message box has its own unique caption. Only one approval modal may
open at a time (including `fs_write_file` under `Ask`), preventing stacked
dialogs.

**Rusty Muse's own windows.** Mouse, keyboard and typing actions are refused
and audited at every level while any Rusty Muse window is in front, including
the muse.ai chat window you type the request into. Bring the app the AI should
work in to the front first. `computer_run_command` is allowed while Rusty Muse
is in front, while still enforcing level checks, `denied_apps` (re-checked live
after approval), `elevated_policy`, Trusted chat expiry/cooldown and approval
prompts. All of these actions are refused while an approval dialog or the kill
switch confirmation is open. Mouse, keyboard and typing actions are also
refused when the foreground window is unknown, and their check repeats right
before input is sent, after any approval closes, re-reading the live denylist
and live `elevated_policy`.
`computer_screenshot` is refused while Rusty Options,
the update popup, the reconnect popup, an approval dialog or the kill switch
confirmation is open. An open Rusty Options, update or reconnect window
blocks screenshots even while minimized; close it to allow them again.
Rusty Options shows the bearer token and side-chat
tokens masked: **Show** reveals one for 30 seconds or until the window loses
focus, and **Copy** works without revealing it. Screenshots larger than 8 MB
of PNG data are downscaled and the result says by which factor.

Zero TCP listeners bind until you explicitly turn a bridge on (and, for file
access, grant a folder). Triggering the **Kill switch** from the tray menu,
**Rusty Options**, or `Ctrl+Alt+Shift+K` (registered only while the bridge
runs) asks for confirmation listing its exact effects:

- Stops the MCP bridge and the tunnel.
- Rotates the bridge bearer token; paste the new token into the muse.ai
  connector afterwards (saved named-tunnel hostname and tunnel token stay in
  place).
- Revokes Trusted chat tokens and sets file access and computer use to Off.
- Stops the processes Rusty Muse started for the AI and the child processes it
  can still find. A process it started is signalled only while Rusty Muse
  holds its handle or its recorded start time still matches. On Linux a child
  process is signalled only while its parent PID and start time still match;
  on Windows descendants are found with a process snapshot, kept only if
  they were created after their parent, and ended by handle while their
  creation time still matches (no `taskkill /T`).
- Processes that survive (elevated or stuck, including surviving child
  processes) are counted and named by PID in the notification and audit log,
  and stay tracked (with their handle or verified start time) so the next
  press tries them again.
- Cancels any approval that is still open: an **Allow** given after the kill
  switch is refused and audited.
- Starts a 30-minute cooldown before Trusted chat can be used again.

Pressing `Ctrl+Alt+Shift+K` a second time while the confirmation dialog is
open bypasses confirmation immediately. Actions are recorded to an append-only
audit log without file contents, typed text or screenshot bytes.

The server listens on localhost only (`POST http://127.0.0.1:<port>/mcp`,
default port `38451`) with loopback `Host` checks (accepting tunnel `Host`
headers only with a valid bearer or trusted-chat capability token), `Origin`
rejection, chunked encoding, `Expect: 100-continue`, keep-alive, 10 MB body
cap, and concurrent request threads. Its 256-bit bridge bearer token persists
across restarts and updates in a local secret store (`bridge-token.secret`,
DPAPI-encrypted per current user on Windows, owner-only `0600` file on Linux,
never written to `config.json`, logs or the audit log). Use **Rotate token**
in **Rusty Options** to replace it on demand; the **Kill switch** also rotates
it immediately.

To connect remote `muse.ai` (**Settings, Connectors, Add custom connector**),
**Rusty Options** (**Connect to Muse (optional)**) stays off by default:
nothing is downloaded and nothing connects until you choose one of three
plain-word options:

- **Connect once with the cloud (recommended)**: connect once through our cloud
  service and stay connected. Closing and reopening Rusty Muse will not
  interrupt the connection, and you will not have to paste anything again.
  Needs internet. During the beta gate, this choice asks for an **Access code**
  for early testers (never auto-provisioned without you entering a code and
  clicking **Connect once**). Rusty Muse generates a persistent per-install
  `install_id` UUID once (stored in `config.json`, kept across updates, token
  rotations and mode switches so re-enabling returns the same address) and
  saves the returned hostname in `config.json` (`tunnel_hostname`) and its
  token in `tunnel-token.secret` (DPAPI-encrypted on Windows, mode `0600` on
  Linux; never logged, displayed or copied).
- **Private quick connection**: nothing leaves this computer except the
  connection itself, and no account or access code is needed, but the
  `trycloudflare.com` address changes every time Rusty Muse restarts, so you
  paste a new link into Muse after every restart. Your persistent access token
  in `bridge-token.secret` stays unchanged until you click **Rotate token** or
  trigger the **Kill Switch**. When a private quick connection becomes **Ready**
  after start, restart or update, the link-only handoff popup displays only the
  new link with a one-click **Copy link** button (`Paste this link into Muse.
  Token unchanged, do not paste token.`) plus a clear note pointing to
  **Connect once with the cloud**. Optional auto-copy in **Rusty Options** is
  off by default and copies the link only (never the token). If the handoff
  window is not already visible (for example after a hidden tray launch), Rusty
  Muse sends a desktop notification with no token and no URL (clicking it on
  Linux, or clicking **Open connection link** in the tray menu on Windows and
  Linux, opens the link handoff window). While Rusty Muse stays tray-resident
  across hide and show, the link stays unchanged and no handoff runs.
- **Use my own connection**: for advanced users. Create your own Cloudflare
  tunnel, or an equivalent server setup, point its public hostname at Rusty on
  this computer (`http://127.0.0.1:<port>`), then paste that hostname and the
  tunnel token into **Rusty Options**. You manage the domain, the tunnel and
  its security yourself. The hostname is saved in `config.json`
  (`tunnel_hostname`) and the tunnel token in `tunnel-token.secret`, never
  returned to the Options page, and passed to `cloudflared` only through the
  `TUNNEL_TOKEN` environment variable.

Users already on a permanent connection (cloud or own) need to do nothing when
updating: the same address and tokens stay in place, the connection auto-starts
to **Ready**, and neither the quick-connection reconnect popup nor the access
code prompt appears. Disabled connections stay disabled across updates and
restarts with zero downloads and zero background processes.

When enabled for the first time, the connection helper downloads pinned
official `cloudflared 2026.12.2` once (about 53 MB on Windows, 39 MB on Linux),
verifies its SHA-256 checksum, retries health checks for up to 96 seconds with
DNS-over-HTTPS fallback (staying alive as **Ready (local lookup delay)** if
local DNS lags), and stops on kill switch, bridge disable, quit, or before an
update installs. Rusty Muse ships no project relay.

While the tunnel setting is on, the tunnel starts again at every launch of
Rusty Muse (Windows sign-in start included) as soon as the bridge runs, and
**Rusty Options** says so next to the switch. `cloudflared` is tied to Rusty
Muse's lifetime: on Windows it runs in a job object that ends it when Rusty
Muse exits for any reason, and on Linux it gets a parent-death signal. At
startup Rusty Muse also ends any `cloudflared` left running from its own
`tunnel/` folder by an earlier run, and leaves every other `cloudflared`
alone.

### Active development

Development resumed on the `beta` branch in December 2026 for Linux support,
audit fixes and beta release tooling. Stable Windows releases stay on `main`
(`1.1.6`) until beta hardware checks pass. Bug reports and test results are
welcome on GitHub Issues.

### Release path and rollback

- Version path: `1.2.0-beta.23`, then further `1.2.0-beta.N` builds only if
  testing finds fixes, then `1.2.0`. `1.2.0` is newer than every
  `1.2.0-beta.N`, so the forward-only update check accepts it.
- The stable `1.2.0` release ships Windows (`Muse_1.2.0_x64-setup.exe`) and
  Linux (`.deb` and AppImage), and its `latest.json` has both a
  `windows-x86_64` and a `linux-x86_64` entry. The same release workflow also
  replaces `beta-latest.json` on the `beta-channel` prerelease with the stable
  manifest, so beta users are offered `1.2.0`.
- Rollback: the updater never downgrades. A bad stable release is fixed
  forward with `1.2.1`. To withdraw a bad stable release, mark its GitHub
  release as a prerelease so `releases/latest` falls back to the previous
  stable; copies already installed stay on the withdrawn version until the fix
  ships.

### Names kept for installed copies

The binary name (`muse-wrapper`), the bundle identifier
(`com.samer.musewrapper`), the per-user data/config folder
(`%LOCALAPPDATA%\com.samer.musewrapper` on Windows,
`~/.config/com.samer.musewrapper` and `~/.local/share/com.samer.musewrapper`
on Linux) and the stable release asset filenames keep their names so updates
preserve your sign-in profile, settings and zoom. From `1.2.0-beta.15`, every
user-visible display name (window title, taskbar button and tooltip, tray
tooltip, Start Menu and Desktop shortcuts, `%LOCALAPPDATA%\Rusty Muse` install
folder, Programs list entry, Linux `.deb` package `rusty-muse` and AppImage
desktop entry) is **Rusty Muse**, and upgrading on Windows migrates legacy
`Muse` shortcuts and uninstall entries owned by `muse-wrapper.exe`.

Per-user install, unsigned: it installs into your own AppData with no
administrator prompt, and Windows SmartScreen warns on first run because the
installer has no code signing certificate. MIT licensed.

## Install

1. Download `Muse_1.1.6_x64-setup.exe` from the release page (or from the latest
   green Actions run, as a build artifact).
2. Run it. If the blue SmartScreen box appears, choose **More info**, then
   **Run anyway**. It appears because the installer is unsigned, not because
   anything is wrong with the file.
3. It installs per user, in your own AppData, with no administrator prompt.
4. Start Rusty Muse from the Start menu. The first launch loads muse.ai and asks you
   to sign in on the site itself. Rusty Muse never sees the password.

Uninstalling keeps your sign-in profile: the uninstaller asks about deleting
application data and leaves it alone unless you tick the box.

## Linux beta

The `beta` branch builds the same Rusty Muse source for Windows and Linux from
one code base. Windows behaviour and stable releases are unchanged; this
section describes Linux beta behavior and the shared beta release downloads.

- **Status**: beta. GitHub Actions builds and tests Windows and Linux and
  packages the Windows installer, Linux `.deb` and Linux AppImage. The Linux
  app has not yet completed a round of real desktop testing. A checklist is in
  [TESTING-LINUX.md](TESTING-LINUX.md).
  The first prerelease also records the open X11 AltGr check.
- **Where it comes from**: beta prereleases are published on the
  [GitHub prereleases page](https://github.com/sameraskar/Rusty-Muse/releases?q=prerelease%3Atrue).
  Each page has direct Windows, `.deb` and AppImage downloads with SHA-256
  checksums. The current beta version is `1.2.0-beta.23`. Beta builds default
  to the `beta` update channel (`beta-latest.json` on the rolling
  `beta-channel` prerelease): Windows NSIS and Linux AppImage builds
  (`APPIMAGE` set) auto-update with signature verification, while `.deb`
  installs check and show a manual download notice. Stable Windows users on
  `1.1.6` stay on `latest.json` and see no update from this prerelease.
- **Install**: download the direct `.deb` asset for Debian, Ubuntu and Linux
  Mint, then run
  `sudo apt install ./Rusty-Muse-1.2.0-beta.23-Linux-x64.deb`.
  For other distributions, download the direct AppImage asset, then run
  `chmod +x Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage` followed by
  `./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`.
  If an older distribution lacks FUSE 2, install `libfuse2` or run the file
  with `--appimage-extract-and-run`.
- **Minimum**: the Linux builds are made on Ubuntu 22.04, so they need glibc
  2.35 or newer (Ubuntu 22.04, Debian 12, Linux Mint 21 or a newer
  equivalent).
  Windows beta testers can download the Windows installer from the same page.
  Install it over the existing Rusty Muse copy. Do not uninstall first, so the
  sign-in profile and settings stay in place.
- **Desktop entry**: the package installs a menu entry named Rusty Muse under
  the Utility category, with icons at 16, 32, 64, 128, 256 and 512 pixels and
  the declared dependencies `libwebkit2gtk-4.1-0`, `libgtk-3-0`,
  `libayatana-appindicator3-1` and `librsvg2-2`.
- **Engine**: Tauri v2 with WebKitGTK. The `.deb` package uses the WebKitGTK
  runtime your distribution ships; the AppImage bundles Ubuntu 22.04
  `libwebkit2gtk-4.1.so.0`, `WebKitWebProcess`, and Wayland runtime libraries
  (`libwayland-cursor`, `libwayland-egl`, `libwayland-server`) alongside GStreamer
  libraries, while loading host GPU drivers (`libEGL`/`libgbm`).
- **Same config and defaults as Windows**: config keys and their defaults are
  the ones in the Configuration section, stored in
  `~/.config/com.samer.musewrapper/config.json`, logs in
  `~/.config/com.samer.musewrapper/logs/`, and WebKit profiles in
  `~/.local/share/com.samer.musewrapper/webkit-profile` (plus
  `webkit-profile-gpu-off` when `gpu_acceleration` is set to `false` in
  `config.json`). Sign-in, settings
  and zoom survive restarts and the hidden threshold the same way.
- **Enable destroy works the same way**: off by default for new installs and
  for anyone upgrading a Windows config, and the tray item is called
  **Enable destroy**. While it is off, a hidden window stays alive in the tray
  so the chat, the draft and any attachment are preserved, and **Destroy now**
  is greyed out and does nothing. Ticking **Enable destroy** allows the
  hidden threshold (30 minutes by default) to destroy the WebKit view and
  leave the small Rust shell and the tray icon, and makes **Destroy now**
  clickable. Summoning restores the last muse.ai page.
- **Links and sign-in**: partner hosts (`facebook.com`, `meta.com`,
  `instagram.com` and subdomains) and other external links open in the default
  browser through the system opener, sign-in navigation stays inside the app,
  and the click-forwarding script keeps its Windows scope.
- **Hotkeys**: on an X11 session `Ctrl+Alt+M` (show and hide) and `Ctrl+Alt+S`
  (screenshot to the clipboard) use the same choices and fallbacks as Windows,
  and the page zoom keys `Ctrl+=`, `Ctrl+-` and `Ctrl+0` act while the window
  is focused. On Wayland most compositors block global shortcuts for apps:
  Rusty Muse logs that registration failed and keeps running with the window
  and tray icon, with no crash.
- **Tray**: the tray icon uses AppIndicator. It needs
  `libayatana-appindicator3-1` (declared by the `.deb`). GNOME Shell needs the
  AppIndicator extension enabled. Under AppIndicator, left-clicking the tray
  icon opens the tray menu rather than toggling the window directly (unlike
  Windows). At startup Rusty Muse checks D-Bus for a `StatusNotifierWatcher`
  host; if none is running (for example stock GNOME without the extension),
  the window still opens and works, closing the window quits the app instead
  of hiding it, and `Ctrl+Alt+M` only brings the window forward. That fallback
  is pending the no-AppIndicator hardware check in `TESTING-LINUX.md`.
- **Screenshots**: `Ctrl+Alt+S` captures the primary screen to the clipboard
  on X11 (Windows computer-use capture and mouse coordinates also intentionally
  target the primary monitor only in v1.2). Wayland clients may not read the
  screen, so on Wayland the capture
  fails gracefully with a logged reason and no crash; use your desktop's own
  screenshot tool there.
- **Notifications**: download completion and other shell messages go through
  the desktop notification service, not Windows toasts, and there is no
  `AppUserModelID` anywhere on Linux. With no notification daemon running
  nothing appears and the log says so.
- **Autostart**: off by default. Ticking **Start with desktop** in the tray
  writes an XDG autostart entry in `~/.config/autostart/`; unticking removes
  it.
- **Permissions, attach and drag and drop**: microphone, camera and site
  notifications (`UserMediaPermissionRequest`, `DeviceInfoPermissionRequest`,
  `NotificationPermissionRequest`) are granted for `https://muse.ai` hosts only
  and explicitly denied elsewhere (matching Windows); the site's file picker
  opens the GTK file chooser; files dropped on the window attach like on
  Windows.
- **Offline page**: the offline page with its Retry button is Windows only.
  On Linux a failed load shows WebKitGTK's built-in error page.
- **Updates**: beta builds default to the `beta` channel (`beta-latest.json`
  on the rolling `beta-channel` prerelease). Signed AppImage builds update in
  place when `APPIMAGE` is set; `.deb` installs cannot self-install and show a
  manual download notice instead. You can switch between `stable` and `beta`
  in **Rusty Options**.
- **Memory**: no memory figures are claimed for Linux. The hidden and
  destroyed states are expected to behave like the Windows ladder, but the
  numbers depend on WebKitGTK and the distribution's browser engine, so they
  are measured by the tester and recorded in TESTING-LINUX.md before any
  number is published.
- **Media and GStreamer**: one AppImage tester on CachyOS saw `appsink` and
  `autoaudiosink` not found lines in the AppImage log while the host GStreamer
  plugins were installed. This is a log report, not yet a confirmed media
  failure: the tester has not said whether audio, video or the microphone
  actually fail, or whether the `.deb` shows the same lines. The likely cause
  is that the AppImage's bundled WebKitGTK runtime looks for GStreamer plugins
  in its own path and does not see the host plugins. On Arch and CachyOS the
  host packages are `gst-plugins-base` (provides `appsink`) and
  `gst-plugins-good` (provides `autoaudiosink`), with `gst-libav`,
  `gst-plugins-bad` and `gst-plugins-ugly` for wider codec coverage. If those
  lines appear with working audio and video, note them as a log line only in
  `TESTING-LINUX.md`; no packaging change is planned until the cause is
  confirmed.
- **Wayland with NVIDIA and Linux Safe Mode (known issue under retest)**: on
  CachyOS (KDE Plasma Wayland, proprietary NVIDIA driver, AppImage), testers
  reported a blank white crash on `1.2.0-beta.1` and a cropped login screen
  with black right/bottom bands and repeated resets on `1.2.0-beta.9`. From
  `1.2.0-beta.21`, when Rusty Muse detects a Wayland session with the
  proprietary NVIDIA driver (`/proc/driver/nvidia/version`, `/sys/module/nvidia`
  or `/sys/module/nvidia_drm`), it sets `__NV_DISABLE_EXPLICIT_SYNC=1`,
  `WEBKIT_DISABLE_DMABUF_RENDERER=1` and `WEBKIT_DISABLE_COMPOSITING_MODE=1`
  before GTK starts, clamps initial logical window dimensions inside scaled
  monitor bounds, keeps GTK WebView allocation synced across resizes and scale
  changes, and stops WebProcess reset loops after 3 unexpected exits inside 30
  seconds with a native GTK3 recovery dialog. User environment variables always
  win and are never overwritten; working popular distros (Ubuntu, Fedora and
  Debian KDE/GNOME on Intel, AMD or Nouveau Wayland, and all X11 desktops)
  receive zero env overrides by default, and `GDK_BACKEND` is never forced on
  normal launch. Affected systems can also opt into **Linux safe mode** via
  `--safe-mode` or **Rusty Options -> Window and memory** (or right-click tray
  -> **Restart in safe mode** on Linux, or the **Launch in Safe Mode** desktop
  action included in the `.deb` package only; forces software rendering plus
  `GDK_BACKEND=x11` when `DISPLAY` is available, while keeping your normal
  sign-in profile). Note for hybrid Intel/AMD + NVIDIA laptops: if
  the `nvidia` kernel module is loaded, the Wayland NVIDIA switches apply
  unless you explicitly set them to `0`. This fix is **not yet proven on real
  CachyOS KDE Wayland hardware**; retest steps are in
  [TESTING-LINUX.md](TESTING-LINUX.md) (section 29).
- **macOS**: out of scope for this beta; no macOS build or package is
  produced.

## First five minutes

- Sign in to muse.ai in the window. It stays signed in across restarts.
- Press `Ctrl+Alt+M` to hide the window. Press it again to bring it back.
- Press `Ctrl+Alt+S` for a screenshot of the primary screen. It lands on the
  clipboard and Rusty Muse comes to the front. Paste with `Ctrl+V`.
- Close the window with X. Rusty Muse keeps running in the notification area; the
  first time this happens Windows shows a notification that says so.
- To really quit: right click the tray icon and choose **Quit Rusty Muse**.

## Hotkeys

| Action | First choice | Fallback 1 | Fallback 2 |
| --- | --- | --- | --- |
| Show and hide | `Ctrl+Alt+M` | `Ctrl+Shift+M` | `Ctrl+Alt+Space` |
| Screenshot to clipboard | `Ctrl+Alt+S` | `Ctrl+Shift+S` | none |

If another program already owns a combination, Rusty Muse tries the next one in the
list and tells you in a notification which one it actually registered. If every
combination is taken it says so and keeps running with tray access only.

Pressing show/hide while the window is visible and focused hides it. While it is
visible but behind other windows it brings it to the front. Hotkeys work while
the window is hidden, minimized or destroyed.

Page zoom has its own keys, which only act while the window has focus:
`Ctrl+=` steps up, `Ctrl+-` steps down and `Ctrl+0` returns to 100 percent. The
tray **Zoom** menu does the same from outside the window.

## Quit, hide and the memory ladder

Rusty Muse has four states, and they are the whole point of the project:

1. Visible. The page runs normally. Memory looks like a browser tab, which is
   expected.
2. Hidden or minimized. The WebView2 controller is set invisible, the memory
   usage target is set low and the page is suspended, like a sleeping tab.
3. Hidden past the threshold (30 minutes by default), with **Enable destroy**
   ticked. The window and the WebView are destroyed completely. Only the small
   Rust shell and the tray icon remain (7.4 MB measured). Summoning recreates the
   window on the last muse.ai page it had finished loading, or on the home page
   if it never got that far.

4. Quit. Nothing stays resident.

The threshold is `hidden_threshold_minutes` in the config file. Whether it can
destroy at all is `destroy_enabled`, the tray **Enable destroy** checkmark.

Measured on a reference machine (Windows 11 Pro, Intel i5-2400, 8 GB DDR3, hard
disk, Radeon HD 6450) on 2026-12-11. These are the frozen v1 numbers, and
`TESTING.md` holds the limits a later build may not exceed. Your own numbers will
differ with the page you have open and the machine you run it on.

| State | Measured | Limit |
| --- | --- | --- |
| Visible, resting | 657.7 MB total working set | 780 MB |
| Hidden and suspended | 310.8 MB private total, 0% CPU | 400 MB, 0% CPU |
| Destroyed | 7.4 MB, the Rust shell only | 25 MB |
| Summon from destroyed | 7 to 10 seconds, still signed in | 20 seconds |

**Unsent drafts are at risk in one mode only.** With **Enable destroy** ticked,
the shell cannot tell whether a voice recording is running, an upload is in
flight or a draft is unsent, because detecting that would need page injection,
which this project does not do. Ticking it means a hidden window may be destroyed
at the threshold and that work is lost. The switch is read every 15 seconds, so
ticking it while the window is already hidden and past the threshold destroys
within 15 seconds, without a restart; unticking it stops the next destroy. With **Enable destroy** unticked (the
default) the WebView is never destroyed automatically, the chat, the draft text
and the attachment stay exactly where they were, and the weight stays at the
hidden and suspended level instead of falling to the 7.4 MB shell. That is the
memory trade: 7.4 MB destroyed, about 310 MB suspended with the state preserved.
Minimizing still suspends the page in both modes, and restoring it is instant.

**Destroy now** in the tray menu does the same thing on demand. It is greyed out
and unclickable while **Enable destroy** is unticked. **Enable destroy** is the
only switch; the 1.1.x **Keep ready** toggle is gone. 1.1.1 wrote Keep ready off
into every config, so 1.1.2's migration read that as "wants destroy" and turned
destroy on for most upgraders. 1.1.3 resets it once, for new installs and for
upgraders alike: after this update **Enable destroy** is off whatever your config
said before, and a tick you make afterwards is kept. To get the 7.4 MB shell, tick
it yourself.

## Tray menu

- **Open Rusty Muse**: show and focus the window, recreating it if it was destroyed.
- **Screenshot to clipboard**: same as the hotkey.
- **Enable destroy**: when on, a window hidden past the threshold is destroyed,
  and **Destroy now** is clickable. Off by default, which keeps the chat, the
  draft and any attachment alive in the suspended page while Rusty Muse sits in the
  tray. Existing installs that had **Keep ready** on are migrated to off.
- **Start with Windows**: when on, Rusty Muse starts in the tray at sign-in without
  creating a WebView until you summon it. Off by default.
- **Check for updates**: a manual check, which runs even when automatic checks
  are off. It always ends on an answer: a progress dialog if the answer takes
  over a second, the version you are on when there is nothing newer, the
  update popup, or a plain reason with **Retry** and **Close**.
- **Download complete dialog**: on by default. A small native dialog names the
  finished file and offers **Open folder** and **Close**. It cannot be refused
  by Windows, so it is the report that always arrives, even when Rusty Muse sits in
  the tray.
- **Check for updates automatically**: on by default. The shell checks once
  shortly after startup and then at most once every 24 hours while Rusty Muse is
  resident, including when the window is destroyed and only the tray is left. A
  failed check waits six hours before the next automatic attempt, so a broken
  endpoint cannot turn the ten minute tick into a retry loop.
- **Zoom**: 80, 100, 110, 125, 150, 175, 200, 225 and 250 percent, with a
  checkmark on the one in use. Inside the window `Ctrl+=` steps up, `Ctrl+-`
  steps down and `Ctrl+0` returns to 100 percent. The choice is saved, so a
  window rebuilt after the destroy threshold, or after a restart, comes back at
  the same zoom.
- **Save log for support**: zips the redacted `muse*.log` files (excluding
  `audit.log` and `audit.1.log`) into the support folder, opens that folder
  and opens a prefilled GitHub issue so you can attach the zip.
- **Open Downloads folder**.
- **Destroy now**: destroys the window and the WebView immediately instead of
  waiting for the hidden threshold. The tray icon stays, and summoning recreates
  the window.
- **Open connection link**: enabled while a quick connection is Ready; opens the
  URL-only handoff popup so you can copy the new Connector URL in one click
  (greyed out when disabled or using a stable named endpoint).
- **Rusty Options**: opens the isolated local settings window alongside the tray
  toggles and `config.json`.
- **Kill Switch (Confirm; 2x Emergency Stop)**: stops the MCP bridge, tunnel,
  and Trusted chat sessions, rotates the bridge bearer token, stops AI-started
  processes, and starts a 30-minute trust cooldown (first press confirms,
  pressing again while open bypasses confirmation immediately).
- **Quit Rusty Muse**: saves state and ends the process.

A second launch of Rusty Muse does not start a second copy: it summons the window that
is already running, even if that window is hidden or was destroyed.

## Updates

Rusty Muse updates itself from its own GitHub releases. The check is done by the Rust
shell, never by the page: the remote muse.ai page has no Tauri API access at all,
and the updater plugin is only reachable from the shell.

When a newer version exists, Rusty Muse opens the **update popup**: a small
local window (`label = "update"`) showing the current and new version, the
channel and the release notes, with three buttons:

- **Install now** downloads the signed installer and runs it. On Windows it
  runs in passive mode, which shows the installer progress without asking
  questions; a Linux AppImage is replaced in place and restarted. On a Linux
  `.deb` install the button reads **Download release** and opens the release
  page instead, because a `.deb` cannot update itself.
- **Later** records that version and stops the automatic prompt for it;
  manual checks still offer it. Closing the popup counts as Later.
- **Open on GitHub** opens the release page in your browser.

**Later** has the focus when the popup opens, so a stray Enter never installs,
and Escape means Later. If the popup window cannot be created, a native
dialog asks the same question (**Update now**, **Later**, **View release
notes**).

**Channels.** `stable` reads `latest.json` from the latest GitHub release;
`beta` reads `beta-latest.json` from the rolling `beta-channel` prerelease.
The default comes from the installed version: a `-beta.` build tracks `beta`,
any other build tracks `stable`. Switch channels in **Rusty Options**; a
switch clears the version you answered Later on. Only versions newer than the
installed one are offered, never a downgrade.

**Installing stops the bridge cleanly, then restarts an enabled tunnel.** Before
the download starts, Rusty Muse stops the tunnel, `cloudflared` and the MCP
server. If the install fails, the bridge is put back the way the settings say.
If the tunnel was enabled and active, Rusty Muse remembers that
(`tunnel_reconnect_pending`) while preserving `tunnel_enabled = true`. On the
first start of the new version, the MCP bridge and the enabled tunnel start
automatically (while a disabled tunnel stays disabled):

- **Stable named endpoint configured**: the fixed Connector URL
  (`https://<hostname>/mcp`) and the persistent bearer token stay the same, so
  the reconnect popup, auto-copy and Ready notification are all skipped and the
  muse.ai connector keeps working automatically once the tunnel reaches
  **Ready**.
- **Quick tunnel (default)**: the quick-tunnel Connector URL changes while your
  persistent bearer token stays the same. The URL-only handoff popup shows live
  startup progress, then presents the new Connector URL with a one-click **Copy
  link** button and `Paste this link into Muse. Token unchanged, do not paste
  token.` (the bearer token is never shown or copied in the handoff popup). If
  the popup is not visible when Ready arrives, a notification fires with no
  token and no URL, and **Open connection link** in the tray menu opens the popup.
- **Open Options**: opens **Rusty Options** and keeps the tunnel running.
- **Close** (also Escape or closing the window): closes the popup and keeps the
  tunnel running.

The popup shows only once: the marker is cleared as soon as startup prepares
it, and closing the popup never alters your `tunnel_enabled` setting (only
**Turn off connection** / **Cancel download** / **Remove helper tool** in **Rusty Options** or the **Kill
Switch** disables it).

The installer signature is verified against a public key compiled into the app
(`plugins.updater.pubkey` in `src-tauri/tauri.conf.json`), so a modified installer
is refused. The update manifest itself is not signed: tampering with it can only
point the app at a file signed with the project key, which may be an older
release. The download URL in the manifest must be an HTTPS github.com address
under this repository's releases. The update endpoints are
`https://github.com/sameraskar/rusty-muse/releases/latest/download/latest.json`
(`stable`) and
`https://github.com/sameraskar/rusty-muse/releases/download/beta-channel/beta-latest.json`
(`beta`).

## Configuration

One hand editable file:

```
%LOCALAPPDATA%\com.samer.musewrapper\config.json
```

Delete it to return to defaults. If it is missing or corrupt, Rusty Muse starts with
defaults instead of failing.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `window.width` | number | `1400` | Restored window width in logical pixels. Minimum 900. |
| `window.height` | number | `900` | Restored window height in logical pixels. Minimum 600. |
| `window.x` | number or null | `null` | Restored left position. Ignored if it would be off screen. |
| `window.y` | number or null | `null` | Restored top position. Ignored if it would be off screen. |
| `window.maximized` | boolean | `false` | Restore maximized. |
| `hidden_threshold_minutes` | number | `30` | Minutes hidden before the WebView may be destroyed, and only when `destroy_enabled` is on. Clamped to 1 to 1440. |
| `gpu_acceleration` | boolean | `true` | Hardware acceleration. Off uses a separate profile, see below. |
| `linux_safe_mode` | boolean | `false` | Linux only: opt-in software rendering plus XWayland fallback (`GDK_BACKEND=x11` when `DISPLAY` is set). Takes effect on restart (or pass `--safe-mode`). Keeps your normal sign-in profile. Ignored on Windows. |
| `destroy_enabled` | boolean | `false` | Allow the hidden window to be destroyed at the threshold and **Destroy now** to work. Off keeps the draft and the attachment alive. Migrated from the retired `keep_ready` and reset to off once during that migration, so the default is off for new installs and upgraders alike. |
| `destroy_default_applied` | boolean | `true` on a fresh install, `false` when the key is missing | Set by Rusty Muse once the migration above has run. Deleting this key resets `destroy_enabled` to off the next time Rusty Muse starts; so does a downgrade to 1.1.2 and back, once. |
| `start_with_windows` | boolean | `false` | Start at sign-in, in the tray. |
| `first_hide_notice_shown` | boolean | `false` | Set by Rusty Muse after the first X-to-tray notification. |
| `download_complete_dialog` | boolean | `true` | Native dialog naming a finished download, with Open folder and Close. The tray toggle writes this. |
| `icon_animation_enabled` | boolean | `true` | Animate the tray and taskbar/window RM line icon on startup, tray hover (60-second rest) and once per hour. Turning off shows static Design 2 immediately. OS reduced-motion settings are also respected. |
| `zoom_factor` | number | `1.0` | Page zoom as a factor: `1.5` is 150 percent. The tray **Zoom** menu and the Ctrl keys write this. Clamped to 0.5 to 3.0. |
| `update_check_enabled` | boolean | `true` | Automatic update checks, at most one every 24 hours. The tray toggle writes this. |
| `last_update_check` | string or null | `null` | Unix epoch seconds (as a string) of the last finished check, written by Rusty Muse. |
| `last_update_failure` | string or null | `null` | Unix epoch seconds (as a string) of the last failed automatic check. The next automatic attempt waits six hours from it. |
| `dismissed_version` | string or null | `null` | Version you answered Later on. Automatic checks skip that version; manual checks still offer it. |
| `dismissed_at` | string or null | `null` | Unix epoch seconds (as a string) of that Later answer. |
| `update_channel` | `"stable"`, `"beta"` or null | `null` | Update channel chosen in **Rusty Options**. `null` follows the installed version: a `-beta.` build tracks `beta`, any other tracks `stable`. |
| `mcp_port` | number | `38451` | Localhost port of the MCP bridge, used only while a bridge is on. A value outside 1024 to 65535 goes back to `38451`. |
| `file_access.level` | `"off"`, `"read_only"` or `"read_write_ask"` | `"off"` | Optional file access bridge. |
| `file_access.allowed_folders` | list of strings | `[]` | Granted folders, added with the folder picker in **Rusty Options**. Empty entries are dropped. The bridge listens only once at least one folder is granted. |
| `file_access.approval_default` | `"allow"` or `"ask"` | `"allow"` | Whether a write runs at once or asks first with a native dialog. |
| `file_access.show_dotfiles` | boolean | `true` | Show generic dotfiles. Secret and credential names stay blocked either way. |
| `file_access.follow_symlinks` | boolean | `true` | Follow symlinks and junctions whose canonical target stays inside the grant. |
| `file_access.chunked_transfer` | boolean | `true` | Allow reads and writes at an offset, in chunks. |
| `file_access.max_file_bytes` | number | `26214400` (25 MB) | Largest file the bridge reads or writes. Clamped to 1048576 (1 MB) to 26214400 (25 MB). |
| `file_access.max_chunk_bytes` | number | `5242880` (5 MB) | Largest chunk per request. Clamped to 65536 (64 KB) to 5242880 (5 MB), and never above `max_file_bytes`. |
| `computer_use.level` | `"off"`, `"observe_only"`, `"ask_every_action"`, `"trusted_allowlist"` or `"trusted_chat"` | `"off"` | Optional computer use bridge. Leaving `trusted_chat` deletes every entry in `trusted_chats`. |
| `computer_use.allowed_apps` | list of strings | `[]` | Apps that skip approval at `trusted_allowlist`. Empty entries are dropped. |
| `computer_use.denied_apps` | list of strings | `[]` | Apps that are always refused, as the foreground app and as a command name. Empty entries are dropped. |
| `computer_use.elevated_policy` | `"ask"`, `"always_allow"` or `"always_refuse"` | `"ask"` | What happens with an elevated foreground window or an elevated command. |
| `computer_use.trusted_expiry` | `"30m"`, `"2h"` or `"forever"` | `"30m"` | How long general Trusted chat lasts once the level is set to `trusted_chat`. |
| `computer_use.trusted_expires_at` | number or null | `null` | Unix epoch seconds when general Trusted chat ends, written by Rusty Muse. `null` with `forever`, or when the level is not `trusted_chat`. |
| `computer_use.trusted_chats` | list of objects | `[]` | Trusted chat capability session metadata: `id`, `label`, `expiry`, `created_at_epoch`, `expires_at_epoch`. Token values are stored in `trusted-chat-<id>.secret` (DPAPI on Windows, `0600` on Linux), never written in plaintext to `config.json` (legacy plaintext entries migrate automatically on startup). |
| `computer_use.trust_cooldown_until` | number or null | `null` | Unix epoch seconds until which Trusted chat stays off, set to 30 minutes after a kill switch. |
| `tunnel_enabled` | boolean | `false` | Built-in Cloudflare tunnel (named or quick fallback). While `true`, the tunnel starts again at every launch once the bridge runs and the verified `cloudflared` is in place. |
| `tunnel_hostname` | string or null | `null` | Optional public hostname for a Cloudflare named tunnel (`https://<hostname>/mcp`). Combined with the stored tunnel token (`tunnel-token.secret`) it provides a fixed Connector URL across restarts and updates; blank or invalid values sanitize to `null`. |
| `install_id` | string or null | `null` | Persistent random RFC 4122 UUID v4 generated once when you choose **Connect once with the cloud**, sent only to `provision.inventads.com` so re-provisioning returns the same hostname. |
| `tunnel_provisioned` | boolean | `false` | `true` when `tunnel_hostname` was provisioned by the Rusty Muse cloud service; `false` for manual own-domain setup or quick mode. |
| `tunnel_auto_copy_url` | boolean | `false` | Optional: automatically copy the new quick-tunnel Connector URL (URL only, never the bearer token) to the clipboard when a quick tunnel reaches Ready. Ignored in stable named-endpoint mode and when the tunnel is disabled. |
| `tunnel_reconnect_pending` | string or null | `null` | Version whose install stopped a running tunnel. Written before the update installs, cleared at startup (popup skipped when a stable named endpoint is active). |

`config.json` no longer stores Trusted chat capability tokens in plaintext:
each side-chat token moves to `trusted-chat-<id>.secret` (DPAPI-encrypted for
the current user on Windows, owner-only `0600` on Linux) alongside the bridge
bearer token (`bridge-token.secret`) and optional named tunnel token
(`tunnel-token.secret`). On Linux `config.json` is also written with mode
`0600`. Every save goes
through a new, randomly named temporary file that is created exclusively and
then renamed over the target file, so a crash never leaves half a file.

### The GPU switch uses its own profile

WebViews with different browser arguments use different data directories, so the
GPU off mode has its own profile folder:

```
%LOCALAPPDATA%\com.samer.musewrapper\webview2-gpu-off
```

Flipping `gpu_acceleration` means signing in again in that profile. The GPU on
profile, `%LOCALAPPDATA%\com.samer.musewrapper\webview2`, is the main one.

## Logs

```
%LOCALAPPDATA%\com.samer.musewrapper\logs\muse.log
```

Plain text, 1 MB per file, at most five files (`muse.log` plus `muse.1.log` to
`muse.4.log`). Lifecycle events only: start, show, hide, suspend result,
destroy, recreate, hotkey registration, blocked navigation origins, navigation
failures, download completion, zoom changes. Never page content, never full URLs, never
anything you typed. Timestamps are UTC.

## Reporting problems

Open an issue at
https://github.com/sameraskar/rusty-muse/issues and use the bug report
template. It asks for the app version, your Windows version, what you clicked,
what happened and the log tail from

```
%LOCALAPPDATA%\com.samer.musewrapper\logs\muse.log
```

Read the tail before you post it and remove anything personal. The log records
origins and hosts only, never page text, but it does record local paths and file
names.

For a security issue, see `SECURITY.md`.

## Clearing sign-in

Delete the WebView2 profile folder while Rusty Muse is not running:

```
%LOCALAPPDATA%\com.samer.musewrapper\webview2
```

The next launch shows muse.ai signed out. Deleting the whole
`%LOCALAPPDATA%\com.samer.musewrapper` folder clears the sign-in profile, the
config and the logs together.

## External links

On a muse.ai page, any link to another host opens in your default browser
instead of inside the window, once per click, whether the page opens it through
a new window or a plain link. That includes facebook.com, meta.com and
instagram.com links in a chat, so a partner page never replaces the chat you
have open. On a partner page itself, its links behave as that site handles
them; an outside link there opens your browser through the new window path.
Sign-in navigation inside the window is unchanged and still finishes in Rusty Muse.

Sign-in (email, confirmation code and authenticator) runs entirely inside the
window and depends on muse.ai's own flow. If muse.ai changes that flow to a
host Rusty Muse does not allow, the blocked host is logged by origin and the allowlist
needs one more entry.

Rusty Muse registers one small script on muse.ai pages only that forwards an outside
click to the browser when the site's own script would otherwise swallow it; it reads no page
content, changes nothing on the page and sends nothing except that one
`window.open` call. The window itself allows muse.ai, facebook.com, meta.com and
instagram.com and their subdomains. A new window on muse.ai itself, and any
non-web scheme such as `mailto:`, does not replace the chat either: the first goes
to your browser, the second is dropped. Every external request and blocked navigation
is logged by origin only (scheme and host, never the path), so the allowlist can
be completed from evidence if a flow ever needs one more host.

The click forwarding script is a deliberate, approved exception to this
project's no-injection rule. The rule stands everywhere else: no other script is
registered, and the script has one job, forwarding a click on a muse.ai page to
a link outside muse.ai. `AGENTS.md` states its exact scope.

## Downloads

Downloads land in your own Downloads folder, the path Windows gives the WebView,
for example `D:\Downloads` if that is where your Downloads folder lives. Files
keep the name the site sends, cleaned where Windows would refuse it: control
characters and `\ / : * ? " < > |` are removed, Unicode format characters such as
the bidi overrides are removed too, and Windows device names such as `CON` or
`LPT1` get a leading underscore (`_CON`), because a leading underscore is a real
file name and `download` is not. A `Content-Disposition` header that only
carries a bare token like `attachment` falls back to the name in the URL.
An existing file is never overwritten: the second copy becomes `name (1).ext`, and
names are reserved as soon as a download starts so two downloads can never share
one, and released when the download finishes, fails or is cancelled. The chosen
name and the WebView2 default path are logged, every toast logs whether Windows
accepted it, the tray tooltip names the file while it downloads and returns to
`Rusty Muse` a few seconds after it ends, and the tray menu has **Open Downloads
folder**. A finished download also raises a small native dialog naming the file
with **Open folder** and **Close**, shown on its own thread so it arrives while
Rusty Muse is hidden in the tray; the tray toggle **Download complete dialog** turns it
off and it is on by default. That dialog is the one report Windows cannot refuse.

## Known limits

- Optional local MCP file access, computer use, and remote connection options
  are off by default on beta builds and listen only on `127.0.0.1` when
  enabled. The persistent access token stays in the local secret store until
  you rotate it or trigger the kill switch. **Connect once with the cloud**
  keeps the same address across restarts (requires internet and an early-tester
  access code during the beta gate); **Private quick connection** needs no
  account or access code, but its `trycloudflare.com` link changes on every
  Rusty Muse restart and must be pasted again; **Use my own connection** lets
  advanced users supply their own domain and tunnel token. Wayland refuses
  direct screen capture and input injection explicitly.
- The kill switch cannot always stop a process the AI started with
  administrator or root rights; its notification says how many may still be
  running, and you close those yourself.
- An unsent draft, a running recording or an upload in flight is lost if the
  window is destroyed at the threshold, which only happens with **Enable
  destroy** ticked. It is off by default and **Destroy now** is disabled while
  it is off.
- A WebView2 crash loses the draft even with destroy off. A browser process
  crash rebuilds the window on the last chat, without focus while hidden; a
  renderer crash asks before reloading, and the reload loses the draft too.
- A left click on the tray icon opens Rusty Muse whenever it is hidden, minimized or
  closed to the tray. Only a window that is already on screen and not minimized
  is hidden to the tray by the same click.
- Untested, accepted: Windows shutdown with Rusty Muse in the tray, the offline page
  on real network loss, and the hotkey on an AltGr keyboard layout.
- Turning GPU acceleration off switches to a separate profile, so sign in once in
  that mode; turning it back on returns to the normal, still signed in profile.
  Rusty Muse warns with a toast the first time the GPU off profile is created.
- The installer and the exe are not Authenticode signed, so SmartScreen may warn
  on first install. The update itself is signed with the project's updater key
  and checked before it runs.
- No Microsoft Store listing. **Rusty Options** in the tray menu opens an
  isolated local settings window alongside the tray toggles and `config.json`.
- No watched folder, no screenshot region selection, no configurable hotkeys.
- Toasts need a registered app identity and Windows notifications on; when a
  toast is refused Rusty Muse logs the reason and the download completion still arrives
  as a dialog. See `TESTING.md`.
- No telemetry and no analytics of any kind.

## Building it

Builds run on GitHub Actions; a local Rust toolchain is optional. The workflow in
`.github/workflows/build.yml` installs Node and Rust, generates the icon set from
`src-tauri/icon-source.png` (alongside the dedicated sharpened
`src-tauri/icons/16x16.png`), runs `cargo fmt --check`, `cargo clippy -D warnings`,
`cargo test` and `npx tauri build`, then uploads the NSIS installer artifact.
A Linux job on Ubuntu 22.04 runs the same checks and packages the `.deb` and
AppImage. Pushing a stable `v<major>.<minor>.<patch>` tag runs
`.github/workflows/release.yml`, which builds the Windows installer
(`Muse_<version>_x64-setup.exe`) and the Linux `.deb` and AppImage, attaches
them to a GitHub release with the matching changelog section, and writes
`latest.json` and `beta-latest.json`. A `v*-beta.*` tag never runs it; it runs
`.github/workflows/beta-release.yml` instead, which publishes a prerelease and
updates `beta-latest.json` on `beta-channel`.

Pinned versions: Tauri 2.13.0, tauri-build 2.8.0, Tauri CLI 2.13.0, the official
plugins global-shortcut 2.4.1, single-instance 2.5.5, autostart 2.7.0, opener
2.7.3, updater 2.14.1, webview2-com 0.39.1 and windows 0.62.2 (the versions Tauri
2.13.0 itself resolves; autostart 2.7.0 needs tauri ^2.12), plus notify-rust 4 for
toasts and winreg 0.52 to write the app identity key that toasts need (write
only: a failed write is logged, nothing is read back). Toasts do not go through a
Tauri notification plugin: its Windows backend discards the result of the call, so
a refused toast still looked sent. The build steps and the rules a change must
follow are in `AGENTS.md`.

## Licence

MIT, copyright Samer Askar, 2026. See `LICENSE`.
