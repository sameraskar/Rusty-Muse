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
- Rusty Muse makes these network requests on its own, and no others:
  - Update checks against `https://github.com/sameraskar/rusty-muse/releases`
    (`latest.json` on the `stable` channel, `beta-latest.json` on the
    `beta-channel` prerelease for `beta`), once shortly after startup and then
    at most once every 24 hours with a six hour wait after a failure, and only
    when automatic update checks are on; a manual check from the tray runs
    whenever you ask. Nothing about you is sent: the
    request carries no identifiers, and the response is a public release
    manifest.
  - Only when you explicitly choose **Connect once with the cloud** in **Rusty
    Options** and click **Connect once** with an early-tester access code: a
    `POST https://provision.inventads.com/v1/provision` request carrying your
    persistent per-install `install_id` UUID, `X-Invite-Code` header, and
    `User-Agent: RustyMuse/<version>` (passed via `curl --config -` stdin so
    the access code never appears in argv or logs; retries at most once on a
    dropped connection or timeout with the same `install_id`). Never called
    automatically on startup or update.
  - Only while an optional remote connection is turned on: the one-time
    download of the pinned `cloudflared` binary from github.com, a
    DNS-over-HTTPS query to `1.1.1.1` when the local resolver lags, the health
    check to the connection's own URL (`https://<hostname>/mcp` for a permanent
    cloud or own connection, or `trycloudflare.com` for the private quick
    connection), and `cloudflared` itself, which connects to Cloudflare. While
    turned on, the connection starts again at every launch, as soon as the
    bridge runs.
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
- **Update popup (`label = "update"`)** runs in a separate isolated local
  window with its own capability manifest (`src-tauri/capabilities/update.json`,
  two commands: `update_get_offer` and `update_respond`), the same strict CSP,
  no click script, and no external navigation. Every command verifies that the
  caller window label is `"update"`.
- **Reconnect popup (`label = "reconnect"`)** is shown for quick-tunnel URL
  handoff after restart or update (skipped when a stable named tunnel endpoint
  is configured or when the tunnel is disabled). It runs in its own local
  window with its own capability manifest
  (`src-tauri/capabilities/reconnect.json`, three commands:
  `reconnect_get_state`, `reconnect_start` and `reconnect_respond`), the same
  strict CSP and no click script. Every command verifies that the caller window
  label is `"reconnect"`, and navigation is locked to the exact
  `reconnect.html` URL. It sends ONLY the validated plain `https://<host>/mcp`
  Connector URL once the tunnel is ready, and NEVER sends, displays or copies
  the persistent bearer token. Optional `tunnel_auto_copy_url` (default off)
  copies only that validated URL and never the token; Ready notifications
  contain neither the token nor the URL.
- **Updates stop and cleanly restart an enabled tunnel.** Choosing **Install
  now** stops the tunnel, `cloudflared` and the MCP server before the installer
  download starts. On the next start, `tunnel_enabled` is preserved untouched:
  if it was enabled, the bridge and tunnel restart automatically (verifying
  `cloudflared`'s FIPS 180-4 SHA-256 on the worker thread and reusing the
  persisted 256-bit bearer token). With a stable named endpoint configured, the
  Connector URL stays fixed and the reconnect popup is skipped; in quick-tunnel
  mode, the quick URL rotates and the reconnect popup opens once to present
  the new URL. If the tunnel was disabled, it stays disabled with zero
  download and zero tunnel. Closing the reconnect popup never changes
  `tunnel_enabled`.
- **Optional local MCP bridges (disabled by default)**: file access and
  computer use are both `off` by default, never prompt on their own, and bind
  zero TCP listeners until explicitly enabled (and, for file access, at least
  one folder is granted). When active, the Streamable HTTP server binds
  `127.0.0.1:<port>/mcp` only (default `38451`), validates loopback `Host`
  headers against DNS rebinding, and checks either the persisted 256-bit
  CSPRNG bearer token or a valid `TrustedChat` capability token in constant
  time.
  - File access denies filesystem/home roots, Rusty Muse app directories
    (including the optional `tunnel/` binary directory), system, credential
    and browser profile folders at grant selection, on config load
    (`Config::sanitize`), and on every runtime request; trailing path
    separators are stripped and every component of a grant root is walked
    before canonicalization so symlink or junction swaps at the leaf or any
    ancestor directory are rejected. Always blocks `..` traversal, UNC/device
    prefixes, ADS, NUL and secret/credential dotfiles (such as `.env` and
    `.ssh`). Allowed-maximum defaults (`ApprovalDefault::Allow`,
    `show_dotfiles: true`, `follow_symlinks: true`, `chunked_transfer: true`,
    25 MB file cap, 5 MB chunk cap) still require canonical target confinement
    strictly inside the grant and can be tightened in **Rusty Options** to
    `Ask`, hidden dotfiles/symlinks, or lower limits. Post-approval TOCTOU
    canonical re-verification and live cap checks (`chunked_transfer`,
    `max_chunk_bytes`, `max_file_bytes`) run before writes, and all native
    bridge approval dialogs (file writes and computer use) atomically claim a
    single modal slot via `own_ui::try_dialog_guard` so simultaneous bursts or
    an open kill switch dialog immediately return `ApprovalOutcome::Busy`
    instead of stacking dialogs.
    The secret names always blocked are `.env` and `.env.*`, `.ssh`, `.aws`,
    `.gnupg`, `.kube`, `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`, `.netrc`,
    `.npmrc`, `.git-credentials`, `.pgpass`, `.envrc`, `.docker`, names
    starting with `credentials` or `secrets`, and names ending in `.pem`,
    `.key`, `.p12`, `.pfx`, `.kdbx`, `.jks`, `.keystore` or `.ppk`; trailing
    dots and spaces are stripped before the check, as Windows does when it
    opens a name. `~/.mozilla/firefox` and the other browser profile folders
    cannot be granted.
  - A whole-file write goes through a temporary file with a random name,
    created exclusively (it fails if anything, a symlink included, already
    has that name) inside the target's verified parent folder, then renamed
    over the target. A planted file or symlink is never opened, followed or
    truncated, and a failed write removes its temporary file. Non-truncating or
    offset chunk writes open the target with `O_NOFOLLOW` on Linux x86_64/arm
    and `FILE_FLAG_OPEN_REPARSE_POINT` plus an open-handle attribute and
    reparse-tag check on Windows (blocking symlinks, junctions, AppExecLinks,
    and unknown tags while allowing non-redirecting cloud placeholders such as
    OneDrive), closing the symlink TOCTOU race. `config.json`
    is saved the same way, with mode `0600` on Linux. `fs_read_file` with
    `limit: 0` is an error.
  - The MCP HTTP server binds `127.0.0.1` only, rejects any `Origin` header
    (`403`), validates loopback or tunnel `Host` headers (tunnel `Host` is
    accepted ONLY with a valid bearer or trusted-chat token checked in constant
    time), sends a separate 128-bit `Mcp-Session-Id` header, enforces a 10 MB
    HTTP body cap, bounds header and body reads with an overall request
    deadline and `stop_flag` polling so slow clients cannot pin slots or
    outlive server stop, handles up to 16 concurrent connections, and logs
    rejection reasons without tokens or request bodies. A request with ambiguous framing
    (both `Transfer-Encoding` and `Content-Length`, or two different
    `Content-Length` values) gets `400` and the connection is closed. A
    JSON-RPC batch array gets `400` with error `-32600` (batches are not
    supported). A malformed `Authorization` header, non-ASCII bytes included,
    is treated as unauthorized.
  - **Trusted chat capability tokens** are named side-chat tokens whose
    metadata lives in `config.json` under `computer_use.trusted_chats` and
    whose secret values live in `trusted-chat-<id>.secret` (DPAPI-encrypted on
    Windows, owner-only `0600` on Linux; legacy plaintext values migrate on
    startup and are stripped from `config.json`). They skip approval only while
    `computer_use.level` is `trusted_chat`. Changing the level away from
    `trusted_chat`, or loading a config with a lower level, deletes both the
    entries and their `.secret` files and writes one `drop_trusted_chats` audit
    line with the count, so any request using a deleted token receives HTTP
    `401 Unauthorized`. Startup also prunes any orphaned
    `trusted-chat-<id>.secret` files whose ids are not present in the loaded
    `trusted_chats` list (including after a config-file downgrade or manual
    edit). While active and not in
    cooldown they also authorize the file access tools; during the 30-minute
    kill-switch cooldown side-chat tokens are rejected with `401` even for file
    tools while the main bearer token stays valid. The main 256-bit bearer
    token is persisted separately from `config.json` in `bridge-token.secret`
    (DPAPI `CryptProtectData` current-user encrypted on Windows; owner-only
    `0600` file on Linux), never logged or audited, rotated on demand via
    **Rotate token** in **Rusty Options**, and rotated immediately by the Kill
    Switch.
  - **Built-in Cloudflare tunnel (optional, disabled by default)**:
    downloads official pinned `cloudflared 2026.12.2` only when enabled in
    **Rusty Options**, verifies exact byte size and a pure-Rust FIPS 180-4
    SHA-256 digest before installing or executing, retries health checks for up
    to 96 seconds with DoH fallback (`1.1.1.1/dns-query` pinning IP via
    `resolve` while preserving SNI and `Host`), passes the bearer token and
    config to `curl --config -` via stdin only (never argv, temp files or
    logs), logs sanitized stderr only, keeps the tunnel alive on local DNS lag,
    and stops immediately on kill switch, bridge disable, quit or before an
    update installs. In **permanent connection** mode (either **Connect once
    with the cloud** via `provision.inventads.com` or **Use my own connection**
    with your own domain, storing a validated public hostname in `config.json`
    `tunnel_hostname` and a validated Cloudflare tunnel token in
    `tunnel-token.secret`, DPAPI-encrypted on Windows and `0600` on Linux),
    `cloudflared tunnel --no-autoupdate run` receives the token solely via the
    `TUNNEL_TOKEN` environment variable (never argv, logs, audit log or Options
    IPC) so `https://<hostname>/mcp` stays fixed across restarts and updates;
    clearing the endpoint or switching to private quick connection preserves
    `install_id` so re-enabling cloud connection returns the same hostname, and
    the Kill Switch keeps the saved hostname and tunnel token. In **private
    quick connection** mode (no account or access code needed), `cloudflared`
    runs with `--http-host-header 127.0.0.1:<port>` and its `trycloudflare.com`
    link changes on every restart. On
    Windows `cloudflared` runs in a job object with
    `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and on Linux it is started with
    `PR_SET_PDEATHSIG`, so it ends when Rusty Muse ends for any reason, a
    crash included. The `curl` or `wget` child that downloads `cloudflared`
    is tied to the app lifetime the same way, and each `.part` name carries
    a per-launch random tag. At startup Rusty Muse ends any `cloudflared`
    process whose executable lies inside its own `tunnel/` folder, left by
    an earlier run, after re-verifying both executable path and process start
    time (holding the process handle on Windows and re-checking before Linux
    `SIGKILL`), and never touches another `cloudflared`. Each tunnel start has
    its own generation, and an old worker that is still finishing can only stop
    or delete the child process and `.part` download it created itself, and an
    older generation never displaces a newer one's child. Stale `.part` files
    of earlier launches are deleted at startup and before each download. A
    displaced or failed download worker removes its own `.part` file via an
    RAII guard (disarmed only after the verified rename succeeds), and
    `tauri-plugin-single-instance` is registered first in `main.rs` so a
    second launch exits before `cleanup_stale` runs. Disabling, cancelling or
    removing the tunnel, and the kill switch, stop the worker before saving
    `tunnel_enabled = false`.
  - Computer use supports `off`, `observe_only`, `ask_every_action`,
    `trusted_allowlist` and `trusted_chat` (with `30m`, `2h` or `forever`
    expiry, separate side-chat capability tokens, user-managed `denied_apps`
    empty by default with no invented automatic denylist, and `ElevatedPolicy`
    defaulting to `Ask` with `AlwaysAllow` and `AlwaysRefuse`). It refuses
    synthetic input and capture on Wayland with explicit errors, and never logs
    typed text or screenshot bytes. A command named `pkexec`, `sudo`, `su`,
    `doas`, `runas` or `gsudo`, or one whose arguments ask for `-Verb RunAs`,
    is treated as elevated whatever the request says, and a command whose
    name is in `denied_apps` is refused. The elevated PowerShell wrapper
    doubles the ASCII apostrophe and the Unicode single quotes `U+2018` to
    `U+201B`, so each argument stays one literal. The run command approval
    shows the command, the arguments (200 characters each, 2000 in total) and
    the working directory; the audit line records only the argument count.
    The approved arguments are the ones that run only for programs that split
    their command line with the Windows C runtime rules; on Windows, an
    elevated `.bat` or `.cmd` target is refused when an argument contains a
    cmd metacharacter (`& | < > ^ % ! " ( )`), an extensionless target is
    resolved through `cwd`, `PATH` and `PATHEXT` (allowing only resolved
    `.exe`/`.com` binaries and failing closed otherwise), and Windows
    drive-relative targets (`C:tool`, `\tool`) fail closed and never bypass
    `denied_apps` or `implies_elevation`. Non-Windows targets
    are not subject to `cmd.exe` reparsing. Fallback approval message boxes
    carry a unique caption each.
    On Linux the foreground app is identified by the basename of
    `/proc/<pid>/exe`, with `comm` only as a fallback.
  - **Rusty Muse's own windows.** The foreground lookup returns the window
    owner's process ID. Mouse, keyboard and typing actions are refused and
    audited at every level and elevated policy while any window of the Rusty
    Muse process is in front, including the muse.ai chat window, so the user
    brings the target app to the front first. `computer_run_command` is
    allowed while Rusty Muse is in front, while still enforcing level checks,
    `denied_apps`, `elevated_policy`, Trusted chat expiry/cooldown and
    approval prompts. While an approval dialog or the kill switch confirmation
    is open, every such action (including `computer_run_command`) is refused,
    whoever sent it. Mouse, keyboard
    and typing input is also refused when the foreground window or its
    process is unknown. That input check repeats right before input is sent,
    under a lock that keeps a new dialog from opening until the input
    finishes. Both input injection and `computer_run_command` re-read the live
    `denied_apps` list and live `elevated_policy` after approval (outside
    `INPUT_LOCK` so no lock inversion occurs), so a denylist edit or switch to
    `AlwaysRefuse` made while the approval dialog was open still blocks the
    action. `computer_screenshot` is refused, with an
    audit entry, while
    Rusty Options, the update popup, the reconnect popup, an approval dialog
    or the kill switch confirmation is open. The window count covers open
    windows, not visible ones, so a minimized Rusty Options, update or
    reconnect window still blocks screenshots. Rusty Options shows tokens masked;
    **Show** reveals one for 30 seconds or until the window loses focus, and
    **Copy** never unmasks it. The reconnect popup never receives, displays or
    copies any token. Windows screenshot capture and coordinate injection
    intentionally target the primary monitor only in v1.2 (secondary monitors
    are out of scope). A screenshot is capped
    at 8 MB of PNG data and downscaled to fit.
  - **Approvals** left unanswered for 120 seconds close as Deny and are
    audited. Every approval records the kill switch epoch when it opens; an
    **Allow** given after the kill switch has run since then is refused and
    audited, for computer use and for file writes. If the kill switch fires
    while an elevated or normal command is still launching (for example during
    a UAC or polkit prompt), Rusty Muse immediately attempts to stop the new
    process, logs and audits the abort with any surviving elevated or stuck
    PIDs, and shows a desktop notification if any process may still be running.
  - The kill switch asks for confirmation first from the tray menu, **Rusty
    Options**, or `Ctrl+Alt+Shift+K` (registered only while the MCP server is
    running). The confirmation lists the exact effects: it stops the MCP
    bridge and the tunnel; rotates the bridge bearer token (keeping saved
    named-tunnel hostname and tunnel token intact); revokes Trusted chat tokens
    and sets file access and computer use to Off; it stops the processes Rusty
    Muse started for the AI and the child processes it can still find (on
    Windows these are found with a process snapshot, kept only if created after
    their parent, and ended by handle while their creation time still matches,
    without `taskkill /T`); processes that survive (elevated, stuck, or
    surviving descendants) are counted and named by PID in the notification and
    audit log, and stay tracked (with their handle or verified start time) so
    the next press tries them again; it cancels any approval that is still
    open; and it starts a 30-minute cooldown before Trusted chat can be used
    again. Rusty Muse keeps the
    handle of every process it starts for the AI and prunes exited ones, so a
    PID the OS has reused for another program is never signalled. A second
    press of `Ctrl+Alt+Shift+K` while the dialog is open bypasses confirmation
    immediately.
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
- **Animated RM tray and window icon**: pre-rendered RGBA frames are embedded
  locally (`src-tauri/icons/anim/frames.bin`) and swapped from the Rust shell
  only, with zero WebView involvement, zero page injection, zero new
  permissions, zero microphone access and zero network requests.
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
  alphanumeric secrets, Windows profile user names (including spaces, with or
  without a trailing slash), and Linux `/home/<user>` paths before lines reach
  disk. **Save log for support** bundles redacted `muse*.log` files only and
  excludes `audit.log` and `audit.1.log`. On Linux, `muse.log`, `audit.log`, and
  generated support zips are created with owner-only `0600` permissions.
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
