# Changelog

All user facing changes to Rusty Muse. Versions match the installer version.

## [Unreleased]
## [1.2.0-beta.23] - 2027-01-01
Fixes all findings `R22-01` through `R22-06` from the `1.2.0-beta.22`
re-audit (`6777b45`): orphaned Trusted chat secret pruning, crash-rebuild
lifecycle flag cleanup and atomic close handling, explicit empty-token auth
rejection, light-mode update error contrast, Windows OneDrive reparse-tag
handling for chunked writes, and `.deb`-only `.desktop` Safe Mode CI
verification plus Linux tray checklist alignment. Stable `1.1.6`,
`latest.json`, bundle identifier, binary name, and icon morph remain untouched.
- Secret pruning and auth hardening: `migrate_and_hydrate_trusted_chats` now
  prunes orphaned `trusted-chat-<id>.secret` files on startup (including after
  a config-file downgrade away from `trusted_chat`), `AppCore::update_config`
  deletes secret files for sessions cleared when leaving `trusted_chat`, and
  `mcp_server::authenticate_token` explicitly rejects empty or whitespace
  bearer/expected/session tokens (`R22-01`, `R22-03`).
- Window lifecycle and close safety: `CloseRequested` now uses atomic
  `take_destroy_allowed_and_mark_closing`, `destroy_now_refusal` also blocks
  while `destroy_closing` is set, and `prepare_crash_rebuild` /
  `finish_rebuild_attempt` ensure `destroy_closing` and `crash_rebuilding` are
  only armed when a live window handle exists and always clear on rebuild
  success, error, timeout, or spawn failure (`R22-02`).
- Update popup error contrast: replaced hardcoded `#ef4444` in `ui/update.html`
  with theme-aware `--error` tokens (`#f87171` dark / `#a52218` light,
  6.26:1 contrast in both themes) (`R22-04`).
- Windows chunked writes: `open_chunk_write_nofollow` now inspects the opened
  handle's reparse tag via `GetFileInformationByHandleEx`, blocking symlinks,
  junctions, AppExecLinks, name-surrogate tags, and tag `0` while allowing
  non-redirecting cloud placeholders such as OneDrive (`R22-05`).
- Linux packaging and docs: `.github/workflows/build.yml`,
  `beta-release.yml`, and `release.yml` now verify `[Desktop Action SafeMode]`
  and `Exec=... --safe-mode` in the built `.deb`; docs clarify that the
  `.desktop` right-click **Launch in Safe Mode** action is `.deb`-only
  (AppImage uses tray **Restart in safe mode** or `--safe-mode`); fixed
  `TESTING-LINUX.md` tray checklist label to **Open connection link**
  (`R22-06`).

## [1.2.0-beta.22] - 2027-01-01
Fixes all findings from the `2027-01-01` pre-`1.2.0` audit on `beta`
(`8243793`): repo hygiene and workflow guards, bridge and file security
hardening, window lifecycle races and Windows foreground raise, Linux Safe
Mode reachability without WebKit, and a warm Bauhaus accessible redesign of
**Rusty Options** and popups. Stable `1.1.6`, `latest.json`, bundle
identifier, binary name, and icon morph remain untouched.
- Repo hygiene and workflows: removed tracked `.mlai/CONVENTIONS.md`, ignored
  tool dot folders and `.local-notes/` in `.gitignore`, removed internal audit
  report filenames from `CHANGELOG.md` and `docs/releases/v1.2.0-beta.10.md`
  through `beta.13.md`, and added hygiene checks plus the AppImage `AppRun`
  env override guard to `.github/workflows/release.yml`, `build.yml`, and
  `beta-release.yml`.
- Security and bridge hardening: `resolve_start_mode` fails closed when a
  saved permanent hostname lacks a readable/decryptable secret (no silent
  downgrade to quick mode); `validate_hostname` rejects IPv4 literals,
  `.localhost`, and exact/subdomain `trycloudflare.com` without rejecting
  lookalikes; cloud provisioning pins response hostnames to `.inventads.com`;
  chunked file writes use `O_NOFOLLOW` on Linux and
  `FILE_FLAG_OPEN_REPARSE_POINT` plus handle metadata checks on Windows;
  Trusted chat capability tokens migrate out of plaintext `config.json` into
  `secret_store` (`trusted-chat-<id>.secret`, DPAPI on Windows, `0600` on
  Linux); `mcp_port` locks while a cloud connection is active; elevated
  Windows PowerShell launches with `CREATE_NO_WINDOW`; primary-monitor-only
  Windows capture scope is documented.
- Window lifecycle and focus: fixed `recreate_window` phase wedge on create
  error, moved `resume` before `show` in the live-window branch, closed the
  `CloseRequested`-to-`Destroyed` summon race with `destroy_closing` /
  `queue_summon_if_destroying`, and added Win32 `AttachThreadInput` fallback
  in `raise_window_foreground`.
- Linux Safe Mode and relaunch: added tray **Restart in safe mode** and
  `.desktop` **Launch in Safe Mode** actions reachable without WebKitGTK,
  extended Safe Mode relaunch PID wait to 30 seconds, treated empty env vars
  as unset, updated recovery dialog wording when `GDK_BACKEND` is user-set,
  and added fractional-scaling unit tests (125%, 150%, 175%, 200%).
- Options and popup UI: disabled Choice 3 **Clear** (and guarded it in Rust)
  so it cannot wipe an active Cloud connection; snapped rejected/empty numeric
  fields back to live config values; replaced generic slate/blue styles with a
  WCAG AA dark/light warm Bauhaus copper palette matching the icon across
  `options.html`, `reconnect.html`, `update.html`, and `offline.html` with
  `<main>`, `:focus-visible`, reduced-motion support, labeled controls, and
  plain-word copy; hid the rotating-link warning when Off; removed hardcoded
  assistant name `Mira` from public UI/toasts and renamed **Open tunnel link**
  to **Open connection link**.
- Docs alignment: updated `README.md` (installer size ~3 MB, `install_id`,
  `tunnel_provisioned`, AppImage bundled libs, current labels), `SECURITY.md`,
  `TESTING.md`, and `TESTING-LINUX.md` (adding `beta.22` rows).

## [1.2.0-beta.21] - 2026-12-30
Focused Linux rendering, fractional-scaling layout, safe mode, and WebProcess
crash-loop recovery fix on `beta` ahead of the stable `1.2.0` merge,
addressing tester reports from CachyOS KDE Plasma Wayland AppImage (`beta.1`
blank-white crash and `beta.9` cropped black bands with constant resets).
Working Ubuntu, Fedora and Debian KDE/GNOME desktops (Intel/AMD/Nouveau
Wayland and all X11 sessions) keep zero environment overrides; Windows
behavior, stable `1.1.6`, and `latest.json` remain untouched.
- Scoped Linux startup env policy (`src-tauri/src/linux_render.rs`,
  `src-tauri/src/platform/linux.rs`): on Wayland with the proprietary NVIDIA
  driver (`/proc/driver/nvidia/version`, `/sys/module/nvidia`, or
  `/sys/module/nvidia_drm`), sets `__NV_DISABLE_EXPLICIT_SYNC=1`,
  `WEBKIT_DISABLE_DMABUF_RENDERER=1` and `WEBKIT_DISABLE_COMPOSITING_MODE=1`
  pre-GTK without forcing `GDK_BACKEND=x11`. User-set environment variables
  always win. Non-NVIDIA Wayland and all X11 sessions receive zero env
  overrides by default. Turning `gpu_acceleration` off now also applies
  pre-GTK software WebKit switches on Linux.
- Initial window size clamping and GTK WebView allocation/scale sync
  (`src-tauri/src/windowing.rs`, `src-tauri/src/platform/linux.rs`): clamps
  initial logical window and minimum sizes on Linux inside scaled monitor
  bounds (leaving 1080p/1440p at 100% unchanged), sets WebView expand/fill
  GTK packing, attaches signals synchronously when mounted, and resyncs
  WebView allocation across `size-allocate`, `Resized`, and
  `ScaleFactorChanged` / `scale-factor` updates.
- WebProcess reset-loop cap and native GTK3 recovery dialog
  (`src-tauri/src/linux_render.rs`, `src-tauri/src/dialogs.rs`,
  `src-tauri/src/platform/linux.rs`): ignores `TerminatedByApi` and deliberate
  window destroys, caps unexpected WebProcess terminations at 3 within 30
  seconds, stops auto-rebuild loops, logs non-secret renderer diagnostics, and
  opens a pure GTK3 recovery dialog offering **Relaunch in Safe Mode**,
  **Retry**, **Save log for support**, and **Quit**.
- Opt-in Linux Safe Mode (`--safe-mode` / `--linux-safe-mode` /
  `--no-safe-mode` CLI flags, `linux_safe_mode` config key, Linux-only toggle
  in **Rusty Options -> Window and memory**): forces software WebKit rendering
  and `GDK_BACKEND=x11` on Wayland when `DISPLAY` is available while keeping
  the normal sign-in profile; safe-mode relaunch prefers `$APPIMAGE` and strips
  `$APPDIR`-scoped `LD_LIBRARY_PATH` entries.
- AppImage packaging guard and retest docs (`.github/workflows/build.yml`,
  `.github/workflows/beta-release.yml`, `TESTING-LINUX.md` section 29,
  `README.md`): verified `AppRun` and `apprun-hooks` carry no active
  `GDK_BACKEND`/`WEBKIT_DISABLE_*` overrides, logged bundled WebKit/Wayland
  runtime diagnostics in CI, and added the exact Stivan `1.2.0-beta.21` retest
  checklist and terminal/driver capture commands.
## [1.2.0-beta.20] - 2026-12-28
Connect-once cloud provisioning, plain-word connection choices, and Options
field blur fix on `beta` ahead of the stable `1.2.0` merge. Existing permanent
connections (own or cloud) survive the update untouched with no reconnect popup
and no access code prompt; stable Windows `1.1.6` and `latest.json` remain
untouched.
- Options text-field blur fix (`ui/options.js`, `ui/options.html`): tracked
  unsaved user edits (`dirtyFields`) across background tunnel polls and Rust
  `notify_changed` refreshes so pasting or typing into `Public hostname`
  (`stable-hostname`) and moving focus to `Tunnel token` never drops characters
  or reverts to the previous saved value, and skipped redundant DOM rebuilds of
  `#folder-list` and `#trusted-chat-list`. Applied the same fix to all sibling
  editable Options inputs (`cloud-invite-code`, `allowed-apps`, `denied-apps`,
  `hidden-threshold`, `mcp-port`, `file-max-file-mb`, `file-max-chunk-mb`).
- Cloud provisioning client (`src-tauri/src/provision.rs`,
  `src-tauri/src/config.rs`, `src-tauri/src/options.rs`): added opt-in
  `options_provision_cloud_endpoint` (Options window only) calling
  `POST https://provision.inventads.com/v1/provision` with `X-Invite-Code`
  (beta access code), `User-Agent: RustyMuse/<version>`, and a persistent
  per-install `install_id` UUID (preserved across updates, token rotation and
  mode changes). Retries once automatically with the same idempotent
  `install_id` on a dropped connection or timeout, maps 403/400/502 and network
  failures to plain-word messages with no raw codes or JSON, stores the
  returned hostname in `config.json` and tunnel token in `tunnel-token.secret`
  (Windows DPAPI, Linux `0600`; never logged, shown or copied), and starts the
  connection on the permanent endpoint.
- Plain-word connection choices (`ui/options.html`, `ui/options.js`,
  `ui/reconnect.html`, `ui/reconnect.js`, `src-tauri/src/reconnect_ui.rs`):
  replaced jargon (`tunnel`, `hostname`, `endpoint`, `provisioning`, `bearer`)
  in the everyday connection flow with three plain-word choices: **Connect once
  with the cloud (recommended)** (beta access code gate for early testers,
  hidden automatically for users already on a permanent connection, never
  auto-provisioned), **Private quick connection** (clearly stating that the
  link changes on every restart and must be pasted again), and **Use my own
  connection** (existing advanced fields with concise self-managed
  explanation). Added the same clear **Connect once with the cloud** guidance
  to the quick-connection reconnect popup.
## [1.2.0-beta.19] - 2026-12-28
Quick-tunnel URL-only handoff polish on `beta`, keeping the persistent bearer
token from `beta.18` unchanged so only the new quick-tunnel link needs to be
pasted to Mira after quit or update (no Cloudflare account or domain required;
optional stable named endpoint stays available). Stable Windows `1.1.6` and
`latest.json` remain untouched.
- URL-only reconnect handoff (`src-tauri/src/reconnect_ui.rs`,
  `ui/reconnect.html`, `ui/reconnect.js`): removed the bearer token from
  `ReconnectState` and the reconnect popup completely. When a quick tunnel
  reaches **Ready** after start, restart or update, the popup shows only the
  validated `https://<slug>.trycloudflare.com/mcp` Connector URL with a
  one-click **Copy URL** button and clear guidance:
  `Paste this link to Mira. Token unchanged, do not paste token.`
- Optional auto-copy quick-tunnel URL on Ready (`tunnel_auto_copy_url` in
  `config.json`, default `false`): toggle added in **Rusty Options** tunnel
  section. When enabled, copies ONLY the validated Connector URL to the OS
  clipboard (Win32 `CF_UNICODETEXT` on Windows, GTK clipboard on Linux) and
  displays a small status line. Never auto-copies the bearer token.
- Ready notification & tray action (`src-tauri/src/notify.rs`,
  `src-tauri/src/tray.rs`): when a quick tunnel reaches Ready while the
  reconnect popup is not already visible (such as hidden tray startup or early
  dismiss), sends a desktop notification with no token and no URL (clicking the
  notification on Linux, or clicking **Open tunnel link** in the tray menu on
  Windows and Linux, opens the URL handoff popup).
- Zero noise for stable named endpoints, disabled tunnels, and tray hide/show:
  named tunnels skip the popup, auto-copy and notification; disabled tunnels
  start zero `cloudflared` processes with zero clipboard or notification
  activity; tray-resident hide/show keeps the quick-tunnel URL unchanged with
  no paste needed. Kill Switch and **Rotate token** remain unchanged.
## [1.2.0-beta.18] - 2026-12-28
Bridge persistence prerelease on `beta`: persistent MCP bearer token and
optional stable Cloudflare named tunnel endpoint so the muse.ai connector
survives restarts and updates without manual reconfiguration. Stable Windows
`1.1.6` and `latest.json` remain untouched.
- Persistent MCP bridge bearer token (`src-tauri/src/secret_store.rs`): stored
  outside `config.json` in `bridge-token.secret` (DPAPI `CryptProtectData`
  current-user encrypted on Windows; owner-only `0600` file on Linux), never
  logged or audited. Added **Rotate token** in **Rusty Options** (with
  confirmation and audit entry); the **Kill Switch** rotates and revokes the
  bearer token immediately while keeping saved named-tunnel settings intact.
- Optional stable Cloudflare named tunnel endpoint (`tunnel_hostname` in
  `config.json` + `tunnel-token.secret` in the local secret store): one-time
  setup in **Rusty Options**. The tunnel token is never logged, audited or
  returned to the UI, and is passed to `cloudflared tunnel --no-autoupdate run`
  only via the `TUNNEL_TOKEN` environment variable. In named mode,
  `https://<hostname>/mcp` stays fixed across restarts and updates and the
  post-update reconnect popup is skipped. Quick tunnel stays available as a
  zero-account fallback and warns visibly that its `trycloudflare.com` URL
  changes on every restart.
- Hardening and UI/docs alignment: avoided per-snapshot DPAPI decrypt by
  checking secret file presence (`secret_store::exists`) in
  `tunnel::configured_mode`, sanitized hand-edited `tunnel_hostname` values in
  `Config::sanitize()`, dropped the quick-tunnel line channel after URL
  discovery, updated **Rusty Options** labels from `Session bearer token` to
  `Bridge bearer token`, updated reconnect popup text, and updated `README.md`,
  `SECURITY.md`, `TESTING.md` (`beta.18-A` through `beta.18-E`) and
  `TESTING-LINUX.md`.
## [1.2.0-beta.17] - 2026-12-27
Final pre-merge deep-audit fix prerelease on `beta`. Stable Windows `1.1.6`
and `latest.json` remain untouched.
- A16-01 (High, owner-found): fixed enabled built-in Cloudflare tunnel being
  turned off across in-app updates. Removed `RECONNECT_HOLD`, updated
  `reconnect_ui::prepare_config()` and `finish()` so they clear the one-time
  `tunnel_reconnect_pending` marker without ever overwriting `tunnel_enabled`,
  moved `mcp_server::reconcile()` ahead of `reconnect_ui::show_on_startup()` in
  `windowing::setup()`, sanitized blank `tunnel_reconnect_pending` values in
  `Config::sanitize()`, and updated `ui/reconnect.html` / `ui/reconnect.js` to
  auto-poll the restarted tunnel and display the fresh rotated Connector URL
  and masked bearer token automatically while disabled tunnels stay disabled.
- A16-02 (Medium): moved startup `cloudflared` FIPS 180-4 SHA-256 verification
  off the main UI / Options IPC thread onto the background `muse-tunnel` worker
  (eliminating double-hashing of ~56 MB on startup and preventing unrelated
  Options edits from silently retrying an `error`-phase tunnel) while still
  failing closed without silent downloads if the pinned binary is missing or
  tampered.
- A16-03 (Medium): routed Linux no-tray close through `windowing::quit()` and
  stopped `mcp_server` in `RunEvent::ExitRequested` / `RunEvent::Exit` so the
  MCP bridge, tunnel, icon worker and Options window tear down cleanly.
- A16-04 (Low): added the Windows PE `ProductName` and transparent Design 2
  icon check to `.github/workflows/release.yml`, matched unquoted `DisplayIcon`
  in `src-tauri/windows/installer-hooks.nsh` legacy fallback cleanup, and
  rejected `POST /mcp` requests with `Content-Length > 10 MB` and
  `Expect: 100-continue` directly with `413 Payload Too Large` before sending
  `100 Continue`.
- A16-05 (Medium, caught in fresh re-audit): transitioned the tunnel runtime
  phase to `starting` before spawning the `muse-tunnel` worker thread so
  `ui/reconnect.js` and `ui/options.js` never observe a stale `disabled` phase
  while background `cloudflared` SHA-256 verification runs.

## [1.2.0-beta.16] - 2026-12-27
Final pre-merge polish prerelease on `beta`: transparent Bauhaus RM icon
everywhere and slower `2200 ms` morph animation. Stable Windows `1.1.6` and
`latest.json` remain untouched.
- Transparent Bauhaus RM icon everywhere: removed the black background box from
  `rm-design1.svg`, `rm-design2.svg`, `src-tauri/icon-source.png`,
  `src-tauri/icons/16x16.png`, all 41 morph frames (`16px`, `32px`, `48px`),
  Windows installer/uninstaller `.ico`, Start Menu and Desktop shortcuts,
  taskbar and tray icons, Linux `.desktop`, `.deb` hicolor icons and AppImage.
  Darkened the copper gradient end (`#c24214` -> `#d85a1c` -> `#d46c26` ->
  `#be5a1c`) for crisp legibility on both dark (`#1C1C1C`) and light
  (`#F3F3F3`) taskbars, verified by unit tests checking transparent corners,
  alpha ratio and `>= 3.0:1` WCAG contrast at `16px` and `32px`, plus Windows
  CI PE verification of the embedded transparent Design 2 icon and
  `ProductName == "Rusty Muse"`.
- Slower `2200 ms` ease-in-out morph (`src-tauri/src/icon_anim.rs`): expanded
  the embedded morph bank from 17 frames (`992 ms`) to 41 frames (`0..=40`,
  `55 ms` per step = `2200 ms` total) with cubic ease-in-out timing. Keeps
  startup-once, tray-hover with 60-second rest, hourly replay resetting hover
  rest, **Rusty Options** toggle, OS reduced-motion suppression, synchronized
  tray + taskbar updates, `Rusty Muse` display name and `com.samer.musewrapper`
  continuity unchanged.

## [1.2.0-beta.15] - 2026-12-27
Fixes both owner-found defects from `1.2.0-beta.14` (app display name and
Windows taskbar icon). Stable Windows `1.1.6` and `latest.json` remain
untouched.
- Display name identity (`Rusty Muse` everywhere): changed `productName` in
  `src-tauri/tauri.conf.json` from `Muse` to `Rusty Muse` while keeping
  `identifier` (`com.samer.musewrapper`), `muse-wrapper` binary name and all
  config/profile paths unchanged. Updated `src-tauri/windows/installer-hooks.nsh`
  to create and stamp `Rusty Muse.lnk` even on `/UPDATE` auto-updates, safely
  remove legacy `Muse` shortcuts, `%LOCALAPPDATA%\Muse` folder, uninstall
  entry and `Run` autostart value only when owned by `muse-wrapper.exe`, and
  call `SHChangeNotify(SHCNE_ASSOCCHANGED)` to flush the shell icon cache.
  Updated `src-tauri/src/app_identity.rs` shortcut paths, Linux `.deb` package
  name (`rusty-muse` with `Replaces`/`Conflicts` on `muse (<< 1.2.0-beta.15)`),
  AppImage `.desktop` verification (`Name=Rusty Muse`), and `release.yml`
  stable asset collection.
- Windows taskbar icon (`ICON_BIG` + `ICON_SMALL`): replaced Tauri's
  `window.set_icon()` call (which only sent `WM_SETICON(ICON_SMALL)` via
  `tao::set_window_icon` and left `ICON_BIG` unset at `0x0`) with a pre-built
  32-bit BGRA Win32 `HICON` bank in `src-tauri/src/platform/windows.rs` that
  sends `WM_SETICON` for both `ICON_BIG` and `ICON_SMALL` on startup, tray
  hover and hourly morph frames. Applied static Design 2 `ICON_BIG`/`ICON_SMALL`
  to secondary windows (`Rusty Options`, `Update`, `Reconnect`), added Win32
  `WM_SETICON`/`WM_GETICON` unit tests, and added CI verification of compiled
  PE `ProductName`, `FileDescription` and Design 2 icon resources.

## [1.2.0-beta.14] - 2026-12-27
Final feature prerelease before stable `1.2.0`: introduces the vector-clean
Bauhaus RM line icon set (Design 2 permanent icon) and native tray + taskbar
morph animation (Design 1 to Design 2). Stable Windows `1.1.6` and
`latest.json` remain untouched.
- Vector assets and static Design 2 icon: replaced the shipped Concept C icon
  set with vector-clean Bauhaus RM continuous-line artwork (`rm-design1.svg`,
  `rm-design2.svg`), updated `src-tauri/icon-source.png` (`1024x1024` RGBA
  Design 2) and optically sharpened `src-tauri/icons/16x16.png` for Windows
  NSIS installer, uninstaller, Start Menu, desktop shortcut, Linux `.desktop`,
  `.deb` and AppImage, and embedded 17 pre-rendered ease-in-out morph frames
  at `16px`, `32px` and `48px` (`src-tauri/icons/anim/frames.bin`).
- Native animation state machine (`src-tauri/src/icon_anim.rs`): runs the
  Design 1 to Design 2 morph once on app start (`992 ms`, anchored eyes),
  replays on tray hover (`TrayIconEvent::Enter`) with a 60-second rest
  cooldown, replays hourly while running (resetting the 60-second hover rest),
  pauses window swaps cleanly when destroyed to tray while tray keeps
  animating, skips tray swaps on Linux desktops with no `StatusNotifierWatcher`
  (stock GNOME), and stops and joins the single Condvar timer thread on quit
  with zero WebView involvement, zero page injection, zero new permissions and
  zero network calls.
- Rusty Options toggle and reduced motion: added `icon_animation_enabled`
  (default `true`) in `config.json` and **Animate tray and taskbar icon** in
  **Rusty Options**, plus automatic OS reduced-motion detection on Windows
  (`SPI_GETCLIENTAREAANIMATION`) and Linux (`gtk-enable-animations`).

## [1.2.0-beta.13] - 2026-12-26
Beta update fixing both findings A12-01 and A12-02 from the `beta.12` read-only audit.
Stable Windows `1.1.6` and `latest.json` remain untouched.
- A12-01: set `bundle.windows.nsis.installerIcon` and `uninstallerIcon` to
  `icons/icon.ico` in `src-tauri/tauri.conf.json` so the Windows NSIS setup
  executable and uninstaller carry the new Rusty Muse orange-red `R` icon
  instead of the default NSIS icon.
- A12-02: updated `options::tests::docs_and_comments_match_current_beta_version`
  to branch on `-beta.` vs stable releases so bumping to stable `1.2.0` on
  `main` verifies `Muse_<version>_x64-setup.exe`, `Muse_<version>_amd64.deb`,
  and `Muse_<version>_amd64.AppImage` without failing `build.yml` or
  `release.yml`.

## [1.2.0-beta.12] - 2026-12-26
Beta update fixing every finding A11-01 and A11-02 from the `beta.11` deep audit
and shipping the new Rusty Muse orange-red `R` icon set across Windows and
Linux. Stable Windows `1.1.6` and `latest.json` remain untouched.
- A11-01: file bridge strips trailing path separators (preserving `/` and drive
  roots `C:\`) and walks every path component of grant roots to reject symlink
  or junction swaps at both the leaf and any ancestor directory on config load
  (`grant_entry_allowed`), at runtime (`resolve_scoped_path_with_opts`), and
  after approval (`verify_post_approval_write`), while avoiding false positives
  on Windows non-redirecting cloud reparse points on ancestors.
- A11-02: added atomic `own_ui::try_dialog_guard` and `ApprovalOutcome::Busy`
  inside `dialogs::ask_bridge_approval` on Windows and Linux so simultaneous
  burst approval requests across file writes and computer use can never open
  more than one modal dialog or race an open Kill Switch confirmation.
- New Rusty Muse icon set: replaced the old white-`M` placeholder with the new
  black-background rusty orange-red `R` with Muse character face (`1024x1024`
  clean transparent-corner RGBA `src-tauri/icon-source.png`), removed stale
  `src-tauri/icon-source.svg`, added a dedicated sharpened `src-tauri/icons/16x16.png`,
  and wired full icon sizes across Windows (`16, 24, 32, 48, 64, 256` ICO frames
  for app window, taskbar, Start Menu, and NSIS installer plus `32x32` tray)
  and Linux `.deb` / AppImage (`16x16`, `32x32`, `64x64`, `128x128`,
  `256x256@2`, `512x512` hicolor icons).

## [1.2.0-beta.11] - 2026-12-26
Beta update fixing every finding A10-01 to A10-08 from the `beta.10` deep audit.
Stable Windows `1.1.6` and `latest.json` remain untouched.
- A10-01: file bridge rejects symlink or reparse grant roots, re-runs
  `is_denied_grant_path` at runtime and in `Config::sanitize` against Rusty
  Muse's own app directories (with normalized Windows verbatim prefixes), and
  re-verifies non-link grant roots in `verify_post_approval_write`.
- A10-02: Windows command guards strip drive prefixes (`C:powershell.exe`,
  `C:runas.exe`) in `basename_lower` and fail closed on Windows drive-relative
  and rooted drive-relative targets (`C:whoami`, `\tool`) in
  `elevated_batch_refusal_with_env`.
- A10-03: `inject_guarded` re-checks live `elevated_policy == AlwaysRefuse`
  against the re-queried foreground window under `INPUT_LOCK`, and
  `fs_write_file` re-checks live `chunked_transfer`, `max_chunk_bytes`, and
  `max_file_bytes` after approval closes.
- A10-04: Linux X11 `char_to_x11_keysym` maps Latin-1 `U+00A0..=U+00FF`
  directly and `€` to `0x20ac` (`XK_EuroSign`), reads the active XKB group via
  `XkbGetState`, falls back from `ISO_Level3_Shift` to `Mode_switch`, and skips
  chords whose required Shift/AltGr modifier keycode is missing.
- A10-05: when the kill switch fires during an elevated Windows UAC, Linux
  `pkexec`, or non-elevated command launch, `spawn_tracked_command` reports any
  surviving elevated or stuck PIDs in the error, logs and writes a `denied`
  audit entry, and notifies the user with a desktop toast.
- A10-06: `tunnel::cleanup_stale` verifies executable path and process start
  time before signalling (holding the process handle on Windows and re-checking
  before Linux `SIGKILL`), and Rusty Options treats tunnel `"error"` state as
  inactive so **Enable tunnel** retries directly in one click.
- A10-07: `fs_write_file` under `ApprovalDefault::Ask` refuses to open a
  second approval dialog while another approval or kill switch modal is open,
  and the local MCP HTTP server bounds header and body reads with an overall
  deadline and `stop_flag` polling so slow clients cannot pin slots or outlive
  `mcp_server::stop()`.
- A10-08: updated `README.md`, `SECURITY.md`, `TESTING.md`, `TESTING-LINUX.md`,
  and `mcp_server.rs` comments to match `1.2.0-beta.11` and verified current
  version alignment via unit tests.

## [1.2.0-beta.10] - 2026-12-25
Beta update fixing every finding F-01 to F-13 from the `beta.9` deep audit.
Stable Windows `1.1.6` and `latest.json` remain untouched.
- F-01: file bridge rejects dangling symlinks on missing-leaf resolution and
  refuses opening symlink/reparse targets directly in non-atomic chunk writes.
- F-02: `basename_lower` trims trailing spaces and dots (closing
  `powershell.exe.` / `runas.exe.` bypasses); `elevated_batch_refusal_with_env`
  resolves dot-in-stem and relative paths through `cwd` and `PATHEXT` (failing
  closed when relative paths lack `cwd`, preserving explicit `.exe`/`.com`/
  `.ps1` handling).
- F-03: `file_bridge::call_tool_with_live_config` and
  `computer_use::call_tool_with_live_config` re-check live levels, folder
  grants, dotfile policy, `denied_apps`, `elevated_policy`, and kill epoch
  after approval closes (outside `INPUT_LOCK` for input injection).
- F-04: resolved symlink targets are checked against `show_dotfiles: false`
  and `fs_list_dir` hides symlinks pointing to secrets or disabled dotfiles.
- F-05: `is_denied_grant_path` blocks home-directory ancestors, `/run`,
  `/.local/share/keyrings`, `/.local/share/kwalletd`, `/.password-store`, and
  `/.var/app`.
- F-06: Linux `kill_pid_tree` verifies the root process start time before
  scanning and before signalling `-TERM` / `-KILL`.
- F-07: Linux X11 `type_text` resolves characters through `XDisplayKeycodes`
  and `XkbKeycodeToKeysym` with `ISO_Level3_Shift` (AltGr) and `Shift_L`,
  falling back cleanly when unavailable.
- F-08: `options`, `reconnect`, and `update` windows build hidden under a
  pre-acquired `own_ui` guard attached before `.show()`; native modal dialogs
  and folder pickers acquire `dialog_guard()`; `spawn_tracked_command` aborts
  and kills tracked AI processes if the kill switch ran during launch.
- F-09: `Save log for support` zips redacted `muse*.log` files only (excluding
  `audit.log` and `audit.1.log`); `mask_home_paths` redacts spaced Windows
  usernames without a trailing slash; Linux creates `muse.log`, `audit.log`,
  and support zips with mode `0600`.
- F-10: updated `README.md`, `SECURITY.md`, `TESTING-LINUX.md`, and
  `dialogs.rs` comments to match actual side-chat token cooldown/revocation
  behaviour, tray menu entries (**Rusty Options** and **Kill Switch**),
  support zip contents, and Linux updater wiring.
- F-11: manual update checks focus an open `update` popup instead of saying
  "already checking"; `updater::offer` saves the reconnect marker when
  `tunnel_enabled && bridge_running` even if the tunnel is in `"error"` phase.
- F-12: `options::request_kill_switch` uses generation-tagged `KillDialogState`
  so stale closes and repeat presses cannot mis-trigger bypasses;
  `record_tree_survivors` keeps surviving descendants of elevated roots in
  `elevated_pids` with `elevated: true`.
- F-13: Linux `ACTIVE_LINUX_DOWNLOADS` matches the exact finished path first
  (falling back to `rposition`); `parse_command_args` rejects non-array or
  non-string `args` elements.

## [1.2.0-beta.9] - 2026-12-24
Beta update allowing `computer_run_command` while Rusty Muse's chat window is
foreground and fixing Q-01 to Q-03 from the `beta.8` re-audit. Stable Windows
`1.1.6` and `latest.json` remain untouched.
- `computer_run_command` own-window exemption: added `decide_run_command_gate`
  and `gate_command`, removing only the own-window foreground refusal for
  `computer_run_command`. Open approval/kill switch dialogs, `off`/
  `observe_only`, `denied_apps` (plus live post-approval re-check),
  `elevated_policy`, Trusted chat expiry/cooldown, and approval prompts remain
  enforced. Mouse, keyboard, typing, and screenshot guards are unchanged.
- Q-01: surviving descendants whose root already exited are re-tracked with
  their verified start time so later kill switch presses retry them safely.
- Q-02: `execute_kill_switch` stops the tunnel and MCP server before saving
  `tunnel_enabled = false`, closing the reverse reconnect-popup race.
- Q-03: `elevated_batch_refusal_with_env` scopes cmd metacharacter refusal to
  Windows and resolves extensionless targets through `cwd`, `PATH`, and
  `PATHEXT` (allowing only resolved `.exe`/`.com` binaries and failing closed
  otherwise).

## [1.2.0-beta.8] - 2026-12-24
Beta update fixing every finding P-01 to P-08 of the re-audit of
`1.2.0-beta.7`. Stable Windows `1.1.6` and `latest.json` remain untouched.
- P-01: `config::load` writes the `drop_trusted_chats` audit entry (with the
  dropped token count) when a lowered level drops stored side-chat tokens.
- P-02: `KillReport` carries `elevated_pids` and `stuck_pids`, and the kill
  switch toast, audit entry and log line count and name surviving PIDs.
- P-03, P-04: `elevated_batch_refusal` also refuses extensionless command
  names (which Windows `PATHEXT` can resolve to `.bat` or `.cmd`) and adds
  `"`, `(` and `)` to the refused metacharacters (`& | < > ^ % ! " ( )`).
- P-05: **Rusty Options** `disable`, `cancel` and `remove` stop the tunnel
  worker before saving `tunnel_enabled = false`, closing the reverse race with
  the reconnect popup close handler.
- P-06: post-approval input injection and `computer_run_command` re-read the
  live `denied_apps` list (outside `INPUT_LOCK`) so entries added during
  approval still refuse the action. `kill_pid_tree` keeps the recorded root
  start time and returns surviving descendant PIDs to `KillReport`.
- P-07: added real Windows (`cmd.exe` to `ping.exe`) and Linux (`sh` to
  `sleep`) descendant-tree kill tests and a real filesystem test for
  `remove_stale_parts`; replaced tautological tests for batch refusal,
  `select_descendants`, `pre_inject_check` and reconnect transitions.
- P-08: `download_and_verify` uses an RAII `PartFileGuard` (disarmed only
  after rename succeeds), `poll_download_slot` removes `part` on displacement
  or wait error, and `windowing::setup` documents why
  `tauri-plugin-single-instance` exits a second launch before `cleanup_stale`.

## [1.2.0-beta.7] - 2026-12-24
Beta update fixing every finding M-01 to M-11 of the re-audit of
`1.2.0-beta.6`. Stable Windows `1.1.6` and `latest.json` remain untouched.
- M-01: input is refused when the foreground app is not the app you approved
  or is on the denylist, checked again right before the input is sent.
- M-02: every message box fallback uses a unique caption.
- M-03: an elevated `.bat` or `.cmd` target is refused when an argument
  contains a cmd metacharacter, and the earlier "exactly the arguments you
  approved" wording is qualified to the Windows argument rules.
- M-04: stale `.part` files left in the `tunnel/` folder by an interrupted
  download are deleted.
- M-05: an older tunnel worker generation never displaces the child process
  of a newer one.
- M-06: the reconnect popup close decision is made in one change, and
  **Enable tunnel** starts the tunnel before the setting is saved.
- M-07: on Windows the kill switch finds child processes with a process
  snapshot, keeps only those created after their parent, and ends each by
  handle while its creation time still matches, instead of `taskkill /T`.
- M-08: new rows beta.7-A to beta.7-H in `TESTING.md` and beta.7-L1 to
  beta.7-L4 in `TESTING-LINUX.md`.
- M-09: all GitHub Actions are pinned to commit SHAs.
- M-10: dropping stored side-chat tokens at load writes an audit line
  `drop_trusted_chats`. (Correction: in `1.2.0-beta.7` this ran only in
  `update_config`, not in `config::load`; fixed in `1.2.0-beta.8` as P-01.)
- M-11: the kill switch notification also counts processes that did not stop,
  and an elevated process with no recorded start time is reported once and
  then dropped.

## [1.2.0-beta.6] - 2026-12-24

Beta update fixing every finding N-01 to N-16 of the re-audit of
`1.2.0-beta.5` and correcting the beta.5 upgrade notes. Stable Windows
`1.1.6` and `latest.json` remain untouched.

- **Security fixes**:
  - N-04: the own-window and open dialog check runs again right before every
    mouse, keyboard and typing action is sent, including after an approval
    dialog, and one lock is held from that check until the input returns.
    Approval and kill switch dialogs take the same lock. Input is refused
    when the foreground app cannot be identified, and refused and audited
    when a Rusty Muse window is in front or a dialog is open.
  - N-05: the elevation check also recognises `-Verb 'RunAs'`,
    `-Verb "RunAs"`, `-Verb RunAs;`, `-Verb:'RunAs'` and `-Verb:RunAs` in any
    case.
  - N-06: an elevated Windows command is started with one command line,
    quoted by the Windows argument rules, so the arguments that run are
    the arguments you approved for programs that split their command line
    with the Windows C runtime rules. Correction: an earlier wording said
    "exactly the arguments you approved" without this qualification, and an
    elevated `.bat` or `.cmd` target is refused when an argument contains a
    cmd metacharacter (`& | < > ^ % !`).
  - N-07: an elevated AI process that survives the kill switch stays
    tracked, so the next press retries it and reports it again until it has
    stopped. An exited Linux `pkexec` child is reaped and does not stay a
    zombie.
  - N-08: the kill switch signals a child process only after checking, right
    before the signal, that its parent and start time still match. The
    dialog wording now says it stops the processes Rusty Muse started and the
    child processes it can still find.
  - N-09: **Rusty Options** describes the kill switch with the same effects
    as the confirmation dialog, and the token expiry label says a Trusted
    chat ends on revoke, kill switch or leaving Trusted chat.
  - N-10: side-chat tokens exist only at `trusted_chat`. Creating one at any
    other level is refused with "Switch Computer use to Trusted chat before
    creating a side-chat token.", and a config loaded at another level drops
    every stored token.
  - N-16: the screenshot size cap counts PNG overhead, so an encoded
    screenshot never exceeds 8 MB.
- **Reliability**:
  - N-02, N-03: the **Tunnel reconnect needed** popup keeps the saved tunnel
    setting in step with the running tunnel. The setting is off while the
    popup is open, **Start tunnel now** turns it on, and closing the popup
    leaves it on only if a tunnel is running. If Rusty Muse ends while the
    popup is open, the next start does not start the tunnel.
  - N-11: the `curl` or `wget` download of `cloudflared` ends with Rusty
    Muse (job object on Windows, parent-death signal on Linux), and `.part`
    file names include a per-launch random value, so an interrupted download
    never collides with the next one.
  - N-12: a tunnel child displaced by a newer worker is killed and reaped.
  - N-13: a timed-out approval is audited as `approval timed out after
    120 s` on every dialog path, and the message box fallback used when the
    task dialog fails also denies after 120 seconds.
- **Documentation**:
  - N-01: the beta.5 release notes and test rows beta.5-A, beta.5-B and
    beta.5-L5 describe what a beta.4 to beta.5 update really does: the
    installed beta.4 updater runs, the tunnel is not stopped and no
    reconnect popup appears. New rows beta.6-A to beta.6-G and beta.6-L1 to
    beta.6-L3 test the new update path from beta.5.
  - N-14: README and SECURITY say that input and `computer_run_command` are
    refused while any Rusty Muse window, the muse.ai chat window included,
    is in front, and that an open (even minimized) **Rusty Options** window
    blocks screenshots.
- **CI**:
  - N-15: `dtolnay/rust-toolchain` and `Swatinem/rust-cache` are pinned to
    full commit SHAs in every workflow.

## [1.2.0-beta.5] - 2026-12-23

Beta update fixing every finding of the deep audit of `1.2.0-beta.4`, adding
a tunnel reconnect popup after updates, and preparing the stable release
workflow for a Windows and Linux `1.2.0`. Stable Windows `1.1.6` and
`latest.json` remain untouched.

- **Security fixes**:
  - A-01: `fs_write_file` and `config.json` saves create their temporary file
    exclusively under a random name in the verified parent folder. A file or
    symlink already at that name is never opened, followed or truncated, so a
    planted `a.txt.tmp` symlink can no longer overwrite a file outside the
    grant. A failed write removes its temporary file.
  - A-02: side-chat capability tokens skip approval only while the computer
    use level is `trusted_chat`. At any other level a request made with one
    asks again. Changing the level away from `trusted_chat` deletes every
    side-chat token and writes one audit line with the number revoked.
    **Rusty Options** says the tokens also authorize the file tools.
  - A-03: mouse, keyboard and typing actions aimed at a Rusty Muse window
    are refused and audited at every level and elevated policy, and every
    such action is refused while an approval dialog or the kill switch
    confirmation is open. `computer_screenshot` is refused while Rusty
    Options, the update popup, the reconnect popup, an approval dialog or the
    kill switch confirmation is open. **Rusty Options** masks the bearer token
    and side-chat tokens: **Show** reveals one for 30 seconds or until the
    window loses focus, and **Copy** works without revealing it.
  - A-04, A-12, A-13: the `computer_run_command` approval shows the command,
    every argument (each cut at 200 characters, 2000 in total) and the
    working directory; the audit log still leaves the arguments out. A
    command named `pkexec`, `sudo`, `su`, `doas`, `runas` or `gsudo`, or with
    arguments asking for `-Verb RunAs`, is treated as elevated whatever the
    `elevated` argument says. The denylist matches the command basename. The
    elevated PowerShell wrapper keeps every argument one literal, including
    arguments with typographic single quotes (`U+2018` to `U+201B`).
  - A-05, A-06: the kill switch terminates only the processes Rusty Muse
    started for the AI that are still running, and their child processes. A
    process is signalled only while Rusty Muse holds its handle or its
    recorded start time still matches, so a reused PID is never hit.
    Elevated AI processes that may survive are counted in the notification
    and the audit line. The kill switch voids every open approval: an
    **Allow** given after it ran is refused and audited, for computer use and
    file writes. An approval dialog left unanswered for 120 seconds closes as
    Deny and is audited. The confirmation dialog states these effects.
  - A-14: the secret denylist also blocks `.jks`, `.keystore`, `.ppk`,
    `.git-credentials`, `.pgpass`, `.envrc` and `.docker`, and trailing dots
    and spaces are stripped before the check. The grant denylist blocks
    `~/.mozilla/firefox` on Linux.
  - A-15: the Linux foreground app name comes from `/proc/<pid>/exe`, so
    names longer than 15 characters match the allow and deny lists; `comm`
    is used only when `exe` is unreadable.
  - A-16: `config.json`, which holds the side-chat tokens, is saved with
    mode `0600` on Linux.
  - A-17 to A-19: the MCP server answers `400` and closes the connection when
    a request has both `Transfer-Encoding` and `Content-Length` or two
    different `Content-Length` values, answers a JSON-RPC batch with `-32600
    Invalid Request` and status `400`, and `fs_read_file` rejects `limit` 0.
- **Reliability**:
  - A-08, A-09, A-10: text handling is safe for non-ASCII characters. A
    download named `Zoë.pdf` no longer crashes the app (this crash also
    exists in stable `1.1.6`), long curl error text with multi-byte
    characters no longer crashes the tunnel worker, and a non-ASCII
    `Authorization` header is answered as unauthorized instead of crashing
    the connection.
  - A-07: every `cloudflared` child, download and `.part` file is tagged with
    its tunnel generation, and an old worker cleans up only its own. Disable
    then Enable during a health check no longer kills the new tunnel.
  - A tunnel worker that ends by panic or error clears its active flag and
    shows an error, so **Enable tunnel** works again without a restart.
  - `computer_screenshot` returns at most 8 MB of PNG data. Larger captures
    are downscaled and the result says by which factor.
- **Update and tunnel**:
  - Choosing **Install now** stops the tunnel, `cloudflared` and the MCP
    server before the download starts.
  - If the tunnel was running, the first start of the new version keeps it
    stopped and shows a **Tunnel reconnect needed** popup once. It explains
    that the Connector URL and bearer token have changed and offers **Start
    tunnel now** (progress, then the new Connector URL and a masked token
    with **Show** and **Copy**), **Open Options** and **Later**. The popup is
    its own local window with its own capability file, light and dark
    themes, keyboard focus and `Escape` for **Later**.
  - At startup Rusty Muse ends any `cloudflared` left running from its own
    `tunnel/` folder and leaves every other `cloudflared` alone.
  - `cloudflared` ends with Rusty Muse: on Windows it runs in a kill-on-close
    job object, on Linux it gets a parent-death signal.
  - **Rusty Options** says that an enabled tunnel starts again at every
    launch.
  - The update popup focuses **Later** first, so Enter on an unread popup
    does not install, and announces loading and error text to screen readers.
- **Release and CI**:
  - The stable release workflow now builds the Windows installer
    (`Muse_<version>_x64-setup.exe`) and the Linux `.deb` and AppImage,
    writes `latest.json` with `windows-x86_64` and `linux-x86_64` entries,
    and replaces `beta-latest.json` on the `beta-channel` prerelease so beta
    users are offered the stable release. It still never runs for a beta
    tag.
  - Workflows use the Node 24 majors of the checkout, setup-node, upload and
    download actions, and pin Rust `1.100.1`.
  - Every build fails if `package-lock.json` exists or a tracked file
    contains an em dash character.
- **Docs**: README, SECURITY, TESTING and TESTING-LINUX now list every network
  request Rusty Muse makes on its own, describe the update and reconnect
  popups and every `config.json` key, state the kill switch and Trusted chat
  behaviour as implemented, say the Connector URL and bearer token change on
  every tunnel or app restart, give the version path and rollback rule, and
  add the beta.5 owner and Linux checks. Release notes
  `docs/releases/v1.2.0-beta.5.md`.

## [1.2.0-beta.4] - 2026-12-23

Beta update fixing built-in tunnel DNS propagation failures, adding Trusted
chat computer use with elevated policy and kill switch confirmation/cooldown,
shifting bridge defaults to allowed maximum, and redesigning the Update
Available / Release Notes popup. Stable Windows `1.1.6` and `latest.json`
remain untouched.

- **Trusted chat & elevated policy**:
  - Added `ComputerUseLevel::TrustedChat` with `30m`, `2h` and `forever`
    expiry (until revoke, disable or kill switch).
  - Added separate capability tokens for side chats, user-managed
    `denied_apps` (empty by default; no invented automatic Meta Muse app
    denylist), and `ElevatedPolicy` (`Ask` default allowing elevated PowerShell
    after approval, `AlwaysAllow`, `AlwaysRefuse`).
  - Added `computer_run_command` tracking AI-started PIDs so the kill switch
    can terminate only AI-started process trees.
- **Kill switch confirmation, bypass & cooldown**:
  - Tray, Options and `Ctrl+Alt+Shift+K` now show an **Are you sure?**
    confirmation dialog stating exact effects (stops bridge, tunnel and trusted
    sessions, kills AI-started PID trees, leaves user processes and PC
    untouched, starts 30-minute trust cooldown).
  - Pressing `Ctrl+Alt+Shift+K` a second time while the dialog is open
    bypasses confirmation immediately.
- **Bridge defaults (allowed maximum)**:
  - Defaults to `ApprovalDefault::Allow`, `show_dotfiles: true` (secret and
    credential files remain blocked), `follow_symlinks: true` (canonical path
    must stay strictly inside grant), `chunked_transfer: true`, 25 MB file cap
    and 5 MB chunk cap.
  - Added chunked `fs_read_file` / `fs_write_file` (`offset`, `limit`, `total`,
    `next_offset`, `eof`) with binary base64 round-trip and 10 MB HTTP body
    cap. Users can tighten back to `Ask`, hide dotfiles/symlinks, or lower
    limits in **Rusty Options**.
- **Built-in tunnel 96-second DNS retry & DoH fallback**:
  - Extended health check retry window to 96 seconds (15 attempts with
    backoff), distinguishing DNS, connect, TLS, HTTP and body errors, and
    logging sanitized curl stderr, hostname and timing (never token or body).
  - Added Cloudflare DoH (`1.1.1.1/dns-query`) fallback pinning the resolved
    IP with curl `resolve` while preserving TLS SNI and `Host`.
  - Keeps the tunnel running during DNS lag (`Waiting for DNS`, Connector URL
    copyable immediately) and shows `Ready (local DNS warning)` instead of
    killing the tunnel if local DNS still lags after 96 seconds.
- **Redesigned Update Available / Release Notes popup**:
  - New isolated local window (`label = "update"`, `capabilities/update.json`,
    `560x540`, min `460x420`) with `15.5px` body text, `21px` title, generous
    line height, scroll-only release notes area, large action buttons,
    light/dark theme support, accessible contrast and keyboard focus (`Escape`
    dismisses).
- Docs: release notes `docs/releases/v1.2.0-beta.4.md`, updated `README.md`,
  `SECURITY.md`, `TESTING.md` and `TESTING-LINUX.md`.

## [1.2.0-beta.3] - 2026-12-22

Major beta update fixing the Cloudflare Tunnel / MCP `RemoteDisconnected` bug,
closing remaining `beta.2` re-audit items, and adding an optional built-in
Cloudflare quick tunnel manager. Stable Windows `1.1.6` and `latest.json`
remain untouched.

- **MCP HTTP fix (`RemoteDisconnected` / empty reply)**:
  - Accepted TCP sockets are now switched explicitly to blocking mode
    (`set_nonblocking(false)`) after `listener.accept()`, fixing the Windows
    `ws2_32` bug where accepted streams inherited non-blocking mode from the
    listener and closed immediately on `WouldBlock`.
  - Added concurrent worker threads (up to 16, RAII-guarded, `503` when full)
    so modal approval dialogs no longer block other MCP requests.
  - Added HTTP/1.1 `Transfer-Encoding: chunked` decoding, `Expect:
    100-continue`, `Connection: keep-alive`, 64 KB header / 2 MB body limits,
    and separate 128-bit `Mcp-Session-Id` headers.
  - Accepted tunnel `Host` headers ONLY when the 256-bit bearer token is valid
    (still rejecting `Origin` with `403` and binding `127.0.0.1` only).
  - Replaced silent closes with explicit `400`/`401`/`403`/`404`/`405`/`413`/
    `503` JSON errors and structured rejection logs (never logging tokens or
    bodies), plus explicit `HEAD`, `GET` (`405`), and `OPTIONS` (`204`) on
    `/mcp`.
- **`fs_write_file` TOCTOU fix**: added `reverify_write_target` after the
  native approval dialog returns Allow and before `write_atomically`.
- **X11 `computer_type_text`**: added full printable ASCII punctuation mapping
  and non-ASCII Unicode input via `Ctrl+Shift+U` hex digits + `Return`.
- **Built-in Cloudflare quick tunnel (optional, disabled by default)**:
  - New `tunnel.rs` module and **Rusty Options** section downloading official
    pinned `cloudflared 2026.12.2` only on first enable, verified with exact
    size and pure-Rust FIPS 180-4 SHA-256, with progress bar, cancel, and
    remove controls.
  - Passes `--http-host-header 127.0.0.1:<port>` and health-checks MCP
    `initialize` through the public `trycloudflare.com` URL (bearer token via
    `curl --config -` stdin only) before showing **Ready**.
  - Stops immediately on kill switch, bridge disable, or app quit. Zero
    download, zero listener, and zero tunnel by default.
  - Shows readonly Connector URL (`/mcp`) and session bearer token with copy
    buttons and plain `muse.ai` setup steps.
- Docs: release notes `docs/releases/v1.2.0-beta.3.md`, updated `README.md`,
  `SECURITY.md`, `TESTING.md` and `TESTING-LINUX.md`.

## [1.2.0-beta.2] - 2026-12-22

Second beta prerelease across Windows and Linux. Stable Windows `1.1.6` and
`latest.json` remain untouched.

- Group 1 audit fixes (F-01, F-02, F-04, F-06, F-07, F-08, F-09, F-10, F-12,
  F-13, F-15, F-16, F-18):
  - Linux permissions now grant `UserMediaPermissionRequest` (mic/camera),
    `DeviceInfoPermissionRequest` and `NotificationPermissionRequest` on
    `https://muse.ai` hosts only (matching Windows) and deny everything else.
  - Linux checks D-Bus for a `StatusNotifierWatcher` host at startup so stock
    GNOME without AppIndicator reliably falls back to quit-on-close.
  - Log redaction now masks Linux `/home/<user>` paths, Windows user names with
    spaces, and URL `#fragment` values, without collapsing digit-host URLs.
  - Linux `gpu_acceleration: false` now applies WebKitGTK
    `HardwareAccelerationPolicy::Never`.
  - Linux downloads now release reserved names even when `path` is `None`,
    always submit a desktop notification, and avoid double thread spawning.
  - Linux GTK dialogs destroy widgets after closing, guard against double
    `source.remove()`, and run the manual update notice off the tray callback.
  - Linux zoom keys reject `MOD5_MASK` (AltGr), `SUPER_MASK` and `META_MASK`.
  - Linux `detect_session` respects explicit `GDK_BACKEND=x11` overrides.
  - Windows permission handler explicitly denies unparseable URIs and requires
    `https`; `navigation::is_allowed` requires `https`; `is_own_page` uses an
    exact URL match.
  - Windows new-window requests require `IsUserInitiated` and external browser
    opens are rate-limited.
  - Support issue prefill text and bug report template are now OS-aware.
- Group 2 packaging, CI and docs alignment (F-03, F-11, F-14, F-17, F-19,
  F-20): Linux CI and beta builds target `ubuntu-22.04` for a lower glibc 2.35
  floor, CI sanity-checks extracted AppImage contents and bundled media libs,
  `build.yml` artifact names reflect the branch, and `README.md`, `SECURITY.md`,
  `TESTING.md`, `TESTING-LINUX.md` and `AGENTS.md` are aligned with the code
  (including reminding maintainers to merge the `!v*-beta.*` guard into `main`).
- Group 3 update channels and beta auto-update (F-05): added `update_channel`
  (`stable` or `beta`, defaulting to `beta` on `-beta.` builds), dynamic
  endpoints (`latest.json` untouched for stable, `beta-latest.json` on the
  rolling `beta-channel` prerelease for beta), forward-only SemVer check,
  per-platform URL sanity checks, download progress logging, signed Windows
  NSIS and Linux AppImage auto-install (`APPIMAGE` set), and manual notice for
  `.deb` installs.
- Group 4 Rusty Options: added isolated local `options` window above **Quit
  Rusty Muse** with its own capability manifest (`capabilities/options.json`),
  strict CSP, destroyed on close, leaving the main `muse.ai` window at
  `permissions: []`. Syncs update channel, auto-check, check now, version,
  **Enable destroy**, hidden threshold, autostart, zoom, download dialog, GPU
  acceleration (restart warning), folders, log zip, file access and computer
  use levels, kill switch, and append-only audit log view with the tray menu.
- Group 5 optional local file access (disabled by default): localhost-only
  Streamable HTTP MCP server (`127.0.0.1:<port>/mcp`, zero listeners until
  enabled and a folder is granted) with loopback `Host` check and 256-bit
  bearer token. Exposes `fs_list_grants`, `fs_list_dir`, `fs_read_file` and
  `fs_write_file` with native folder picker, read-only default, per-write
  native approval (default **Deny**), system/secret/app-dir denylist, canonical
  confinement, symlink/junction/reparse/UNC/ADS/NUL/dotfile rejection, 1 MB and
  30 req/min limits, and append-only audit log without file contents.
- Group 6 optional computer use (disabled by default): adds levels `off`,
  `observe_only`, `ask_every_action` and `trusted_allowlist` over the same
  local MCP server (`computer_screenshot`, `computer_mouse_move`,
  `computer_mouse_click`, `computer_mouse_scroll`, `computer_type_text`,
  `computer_key_press`), pure-Rust PNG/Base64 encoders, elevated/root window
  refusal, per-action approval defaulting to **Deny**, 30 req/min limit,
  Wayland explicit restriction errors, X11 runtime `dlopen` (`libX11.so.6`,
  `libXtst.so.6`), and dynamic global kill-switch hotkey `Ctrl+Alt+Shift+K`
  registered only while the MCP server is running.
- Linux: on a Wayland session with the proprietary NVIDIA driver the app sets
  `WEBKIT_DISABLE_DMABUF_RENDERER=1` and `__NV_DISABLE_EXPLICIT_SYNC=1` at
  startup unless already set by the user. X11, `GDK_BACKEND=x11`, and other
  drivers are unchanged.
- Docs: release notes `docs/releases/v1.2.0-beta.2.md`, updated `README.md`,
  `SECURITY.md`, `TESTING.md` and `TESTING-LINUX.md` covering Rusty Options,
  update channels, optional MCP bridges, Stage 0 `muse.ai` custom connector
  notes, and hardware-pending Linux retest steps.

## [1.2.0-beta.1] - 2026-12-19

First beta prerelease for the Linux build and the beta release system. This is
not a stable release and does not change the Windows updater manifest. Stable
Windows users see no update from this prerelease. Windows behaviour is
unchanged.

- One source compiles for Windows and Linux from the `beta` branch. Tauri v2
  on Linux uses WebKitGTK with target gated `gtk` and `webkit2gtk`
  dependencies; Windows keeps its WebView2 code path behind `cfg(windows)` and
  the same shared logic.
- Linux build: window, single instance, tray icon and menu with the same
  items and **Enable destroy** semantics, close to tray, config and logs under
  `~/.config/com.samer.musewrapper/` with the same keys and defaults as
  Windows, WebKit profiles under `~/.local/share/com.samer.musewrapper/`.
- Linux links: navigation allowlist, partner links through the system opener
  to the default browser, sign-in stays in the app.
- Linux downloads save to `~/Downloads` without silent overwrite and notify
  through the desktop notification service.
- Linux microphone permission for muse.ai hosts, GTK file picker attach,
  drag and drop attach.
- Linux hotkeys on X11 (`Ctrl+Alt+M`, `Ctrl+Alt+S`, and the page zoom keys
  `Ctrl+=`, `Ctrl+-`, `Ctrl+0`);
  Wayland compositors block global shortcuts, so the app logs it and keeps
  running without crashing.
- Linux screenshot to the clipboard on X11; Wayland degrades with a logged
  reason.
- Linux autostart off by default; ticking **Start with desktop** writes an
  XDG autostart entry in `~/.config/autostart/`.
- Linux hide keeps the chat, draft and attachment while the tray is resident
  with **Enable destroy** off; with it ticked the hidden threshold destroys the
  WebKit view to the small shell and summoning restores the last page. No
  Linux memory numbers are claimed until a tester measures them.
- Linux updates are not wired in beta: the manual check shows a plain notice
  and the automatic check does nothing.
- Packaging: `.deb` (dependencies `libwebkit2gtk-4.1-0`, `libgtk-3-0`,
  `libayatana-appindicator3-1`, `librsvg2-2`) and `.AppImage`, with a custom
  desktop entry named Rusty Muse and generated icons. The beta prerelease page
  includes direct Windows, deb and AppImage downloads with SHA-256 checksums.
  CI runs format, Clippy with warnings denied, locked tests and locked builds
  on `windows-latest` and `ubuntu-latest`.
- Docs: README Linux beta section, TESTING-LINUX.md tester checklist.
- Linux audit fixes: downloads keep the file name muse.ai suggests (the
  Content-Disposition name WebKitGTK reports, else the URL's last segment)
  instead of saving as `download`, and repeat downloads still get numbered
  copies. A desktop that refuses the tray icon no longer stops the app from
  starting: the window opens, closing it quits instead of hiding, and the
  hide hotkey only brings the window forward. Linux download logs carry only
  scheme, host and file name, never the full URL.
- Linux package: menu icons at 32, 128, 256 and 512 pixels, without the
  Windows `.ico`; CI checks the built `.deb` for the Rusty Muse desktop entry,
  the AppIndicator dependency and every installed icon size.
- First GitHub beta prerelease with direct Windows, Debian package and
  AppImage downloads, checked SHA-256 sums and versioned notes. Beta tags are
  excluded from the stable Windows release workflow and updater manifest.

## [1.1.6] - Rusty Muse

Muse is now Rusty Muse. The new name shows in the window title, the tray
tooltip and menu, dialogs, toasts and the offline page. The repository moved
to https://github.com/sameraskar/rusty-muse. GitHub redirects the old
address, and installed copies keep finding updates.

Rusty Muse is an unofficial open source wrapper for muse.ai. It is not made
by, endorsed by or affiliated with muse.ai or Meta. An official Muse app for
Windows is available on the Microsoft Store
(https://apps.microsoft.com/detail/9ppfk9b2fp5m). Rusty Muse is a separate,
independent project that focuses on privacy, a small Rust shell and fewer
permissions.

Enable destroy is off by default, for new installs and for upgraders. Left
off, nothing is destroyed: while the app sits in the tray, the page keeps
your chat, your draft and any attachment, and Destroy now in the tray menu is
greyed out. Tick it if you want the hidden app to fall to a shell of about
7.4 MB. After the hidden threshold, the WebView is destroyed and only the Rust
shell and the tray icon remain. When you summon the app, it reloads the last
chat and you are still signed in, but the draft is gone.

Development is paused until mid January 2027. What happens after that depends
heavily on adoption: if people use the app and ask for more, development
continues. Bug reports are still welcome, and critical fixes will be
considered.

The installer file name, install folder, Start Menu shortcut, binary name and
bundle identifier keep their old names on purpose. Renaming them would make
an update install a second copy, break toasts and lose your sign-in, settings
and zoom.

## [1.1.5] - stable base

No new control. This release closes the 1.1.4 re-audit and is the base the
beta branch starts from.

Rusty Muse is an unofficial wrapper. It is not affiliated with, endorsed by or
connected to muse.ai or Meta.

- **Installing and updating.** Windows SmartScreen may warn on a fresh install
  because the installer is not code signed with a publisher certificate; choose
  More info, then Run anyway. An installed 1.1.x offers this version through its
  own update dialog, so no manual download is needed.
- Sign-in (email, confirmation code, authenticator) stays inside the app. A
  partner link clicked in a chat opens in your default browser and leaves the
  chat untouched.

- **Enable destroy stays off by default, upgraders included.** Nothing in this
  release turns it on. With it off, Rusty Muse keeps the page, the chat, the draft and
  any attachment while it sits in the tray. Tick it only if you want the 7.4 MB
  tray shell instead of a suspended page; a summon after a destroy then reloads
  the last chat, and the draft is gone.
- A crash rebuild, and a summon after a destroy, go back to the chat on screen.
  Rusty Muse now records the address on every change, including moves between chats
  that never reload the page. Only https muse.ai addresses are kept.
- A crash rebuild never takes focus while hidden, minimized, or on screen but
  behind another window. A browser crash still loses the draft; see Known
  limits in `README.md`.
- A page that fails while Rusty Muse is in the tray no longer raises a dialog over
  your work. The reload question waits for the next time you open Rusty Muse.
- A minimized rebuild gets the same suspend retry as a hidden one.
- A summon pressed during a crash rebuild is no longer lost, and a destroy
  that fails to close the window no longer leaves a summon behind.
- The log keeps only the scheme and host of any address, from Rusty Muse or from a
  library, so chat and video paths never reach `muse.log`.
- Docs corrected to match the code: the click script's scope, the update
  manifest wording, the destroy marker default and its reset after a
  downgrade, and stale test steps.

## [1.1.4] - re-audit of 1.1.3 closed

No new control. The remaining findings from the re-audit are fixed, with unit
tests on the pure decision logic and machine tests listed in `TESTING.md`.

- Partner links inside a chat leave through clicks as well as new windows: a
  plain `facebook.com`, `meta.com` or `instagram.com` link in the chat body
  opens in your default browser, and the chat, the draft and any attachment
  stay in the window. The click script now runs on muse.ai documents only and
  forwards every anchor to a host outside muse.ai; it reads no page content and
  changes no DOM.
- A crash rebuild goes back to the last muse.ai page the window had finished
  loading, not the home page, and never takes focus while still hidden. If the
  crash lands before the first page finishes loading, the rebuild starts on the
  home page; the window never saw a page to go back to.
- A rebuilt hidden window is suspended again once its page has loaded, so a
  page that never finished loading cannot stay awake (minimized followed in
  1.1.5).
- A destroy that is waiting for a download is no longer raced by a failing
  window: the decision is made under the same lock as the phase, and
  **Destroy now** clears the wait so the next hidden period destroys on time.
- New-window requests now log whether the gesture was user initiated, so a
  gesture-less `window.open` can be judged from the log. Behaviour is
  unchanged pending that machine test.
- Window positions survive a monitor that reports an unusable scale factor.
- The update manifest is not signed; `README.md` now says so, and a
  `rust-version` of 1.82 in `Cargo.toml` matches the code the minimum toolchain
  must compile.

## [1.1.3] - audit fixes, and one migration correction

The re-audit of 1.1.2 is worked through in this release. No new control; the
only user visible change is that **Enable destroy** is now off for everyone after
the upgrade, which is what 1.1.2 meant but did not deliver.

- **Enable destroy is off for every install, upgraders included.** 1.1.1 wrote
  Keep ready off into every config, and the 1.1.2 migration read that as "wants
  destroy", so most upgraders ended up with destroy on and lost the state
  preservation 1.1.2 promised. A one time migration now resets that converted
  value to off and marks the config so a later tick is never reset again. Tick
  **Enable destroy** yourself if you want the 7.4 MB shell and accept the risk to
  an unsent draft.
- Links that open a new window on facebook.com, meta.com or instagram.com now go
  to your default browser like any other outside link, instead of replacing the
  chat. Sign-in navigation inside Rusty Muse is unchanged, so the sign-in flow still
  finishes in the window.
- A summon that lands while a destroy is in flight now queues the window for a
  rebuild instead of leaving the shell with no window.
- A rebuilt window is shown or hidden where it was before the failure, waits for
  the failed window to go away before it is created, and starts each window with
  its own offline state.
- Start with Windows is realigned after the tray is built, so the checkmark and
  the startup log agree with Windows on first start.
- A minimized window never saves its geometry or starts the destroy clock.
- **A download in flight holds the destroy**, and the hold is logged once rather
  than on every check.
- A new window on muse.ai, and any non-web scheme such as `mailto:`, no longer
  replaces the chat: the first opens in your browser like an outside link, the
  second is dropped, so a mail link cannot take the window away from your draft.
- The 1.1.2 changelog overstated one zoom fix: zoom steps do not skip a hidden
  window. The line now says what the code does. The other 1.1.2 lines are
  unchanged and backed by tests.
- Docs and code comments corrected where they disagreed with the code: the
  update check follows GitHub's redirect (the signature is the protection, not
  redirect refusal), Rusty Muse also writes a registry key for its app identity and,
  when ticked, an autostart Run entry, the issue form no longer claims paths are
  never logged, and the top level docs describe destroy as depending on
  **Enable destroy**.

## [1.1.2] - review fixes, and a switch for destroy

The full code review of 1.1.1 is worked through in this release. Everything
below is a fix to behaviour that was already promised; the only new control is
**Enable destroy**.

- **Enable destroy replaces Keep ready.** One tray checkmark decides whether a
  hidden window may be destroyed after the threshold. Ticked: the threshold
  destroy runs and **Destroy now** is clickable. Unticked, and it is off on a new
  install: no automatic destroy ever runs, **Destroy now** is greyed out, and the
  chat, the draft text and any attachment stay alive in the suspended page while
  Rusty Muse sits in the tray. The memory trade is explicit: 7.4 MB for the shell alone
  when destroyed, or the suspended level with the state preserved. An install
  that had Keep ready on is migrated to destroy off, and one that had it off is
  migrated to destroy on, so nothing starts destroying work that used to be kept.
- Minimizing no longer counts as hiding. The page is suspended while the window
  sits on the taskbar, the taskbar button stays, and the destroy clock does not
  start. Restoring resumes the same page instead of reloading it.
- The offline page now appears only when it should. It was blocked by the app's
  own allowlist, and any failed muse.ai navigation replaced the page; now it
  loads for a first load that really failed at the network, never over a working
  chat.
- AltGr characters (`Ctrl` plus `Alt` on Windows) are typed into the page again
  instead of being read as zoom shortcuts.
- Start with Windows failures reset the checkmark to what Windows actually has,
  and the startup log line shows the new state rather than the old one.
- A failed window destroy is retried after another full threshold instead of
  never, and the phase it leaves behind is the one that matches the live window.
- A download in flight holds the threshold destroy until it finishes, so a long
  download is not lost to the memory saving.
- A manual update check that fails no longer delays the next automatic check by
  six hours, and a manual check can no longer leave the update path thinking a
  check is still running.
- Crash handling follows the kind of process that failed. A renderer failure
  offers the reload dialog once rather than several stacked ones, a failure
  WebView2 recovers from is left alone, and a dead browser process is rebuilt
  instead of being asked to reload.
- Summoning the window during an in-flight destroy keeps it: the summon is
  replayed once the rebuild is done instead of hiding the window just asked for.
- Closing Rusty Muse at a Windows shutdown, restart or logoff never holds the session
  open. Only a window close with no system shutdown behind it keeps Rusty Muse in the
  tray.
- A tray click toggles by what the window is doing, not by whether it has focus,
  so a click on a visible window hides it as the docs describe.
- Downloads keep the real file name more reliably: Unicode format characters,
  including the bidi overrides that make Explorer show a different name from the
  file on disk, are removed along with the characters Windows refuses.
- The "still running" tray notice is recorded when it is shown, so it appears
  once rather than on every close.
- The logger and the panic hook start before any app setup, so a crash during
  start-up is written to the log instead of vanishing.
- Links from the page reach the default browser only for `http` and `https`. A
  `file:` or registered custom scheme URI is ignored and logged.
- The release workflow now refuses to publish when the tag and the three version
  files disagree, and every CI and release build resolves dependencies from the
  committed lock file with `--locked`. The updater crate is pinned exactly.
- Documentation corrected where it described behaviour the code did not have:
  update checks do happen, device names get a leading underscore, notifications
  are granted to muse.ai, uninstall keeps only the profile, and the script count
  includes Tauri's own bootstrap.

## [1.1.1] - zoom to 250 percent and reproducible builds

- Zoom steps reach 250 percent. The tray **Zoom** menu now offers 80, 100, 110,
  125, 150, 175, 200, 225 and 250 percent, and `Ctrl+=` walks the same ladder.
  A stored zoom from an older build is untouched and still applies.
- Reproducible builds. `src-tauri/Cargo.lock` is committed, so CI and a local
  build resolve the same dependency versions instead of the newest matching one.
- First release delivered by auto-update. A 1.1.0 install offers 1.1.1 in the
  update dialog, downloads the signed installer, verifies its signature and
  installs it in place.

## [1.1.0] - automatic updates and crash visibility

The update path, the crash path and the download path are finished in this
release.

- Automatic updates. A native dialog offers Update now, Later or View release
  notes. Update now installs a signed NSIS installer in passive mode. The shell
  checks shortly after startup and then at most every 24 hours while Rusty Muse is
  resident, including when the window is destroyed and only the tray remains.
  Later records that version so automatic checks stop offering it; manual checks
  still do. The tray gains Check for updates, Check for updates automatically
  and Destroy now.
- Check for updates always answers on a native dialog, never a toast alone: a
  **Checking for updates** progress dialog when the answer takes over a second,
  **You are up to date** with the version, the update offer, or **Could not check
  for updates** with a plain reason and **Retry** and **Close**. Automatic checks
  stay quiet unless an update exists.
- Update check backoff. A failed automatic check is not retried for six hours,
  and the 24 hour cadence still runs from the last successful look, so a broken
  endpoint cannot turn the ten minute tick into a retry loop. The log holds one
  line per attempt.
- Crash visibility. A panic in the shell now writes its location and message to
  the same rotating log, instead of disappearing. When the WebView2 process
  itself dies, the failure is logged and Rusty Muse offers to reload the page.
- Save log for support. The tray action zips the log files, opens the support
  folder and opens a prefilled GitHub issue, so a report arrives with the
  version and the log attached by hand.
- Downloads. The name the site sends is cleaned before it is used: control
  characters, path separators and Windows reserved names are removed, a bare
  token such as `attachment` never becomes the file name, and `filename*` wins
  over `filename` in `Content-Disposition`. The reserved name is released when
  a download finishes, fails or is cancelled, so the next download of the same
  name does not take a numbered copy. A download shows a toast at its start and
  its end, and the tray tooltip names the file while it runs, then goes back to
  the plain tooltip.
- Toast delivery. Windows shows a toast only when the AppUserModelID resolves to
  a registered app, and the notification plugin discarded the result of that
  call, so a refused toast still logged as shown. Rusty Muse now sets its process app
  id, writes the `HKCU` AppUserModelId key with the display name and the icon,
  and checks for the Start Menu shortcut at startup, logging which part is
  missing. The toast call goes straight to the Windows API and logs every
  attempt with its outcome, accepted or the error and its HRESULT. The installer
  stamps the AppUserModelID on the Start Menu shortcut on every install,
  including an update or a silent install.
- Download complete dialog. A small native dialog names the finished file and
  offers **Open folder** and **Close**, on its own thread, so it appears even
  while Rusty Muse is in the tray. The tray gains **Download complete dialog**, on by
  default. The update dialog wording is now **Could not reach the release
  server.**
- Permissions. Microphone and camera are granted to muse.ai only. The sign-in
  hosts that stay inside the window get no native permission at all.
- Page zoom. The tray gains a **Zoom** submenu: 80, 100, 110, 125, 150, 175 and
  200 percent, with a checkmark on the one in use. Inside the window `Ctrl+=`
  steps up, `Ctrl+-` steps down and `Ctrl+0` returns to 100 percent. The choice
  is stored as `zoom_factor` in the config, clamped to 0.5 to 3.0, so a window
  rebuilt after the destroy threshold, or after a restart, comes back at the
  same zoom. The keys go through WebView2's accelerator callback and the page
  script count is unchanged: the click forwarder is still the only script. Every
  change writes one `zoom` line to the log. The default stays 100 percent.
- Startup. The reachability probe that ran before the window was created is
  gone. It blocked the first paint on a slow network; the window now opens
  immediately and a failed first load shows the offline page instead. Build and
  show timings are logged.
- Reliability. A summon during an in-flight destroy no longer leaves a window
  that a later close destroys without hiding to the tray. Config writes are
  atomic, so a crash mid-write cannot leave a half written file. Clipboard
  writes retry when another process holds the clipboard. WebView2 strings are
  freed after reading, so the permission, download and new window handlers no
  longer leak.

## [1.0.0] - first finished release, Stage B

The Stage A gate passed on SAM_11 on 2026-12-11 with 0.1.3, so 1.0.0 closes the
remaining Stage B gaps and freezes the measured numbers as the regression bar.

- Log rotation. The rename chain stopped one step early, so `muse.4.log` was
  deleted on every rotation and never filled: four files were kept instead of the
  documented five, and the oldest day of history went missing before its turn.
  The chain now fills every archive slot, and two unit tests pin the plan and the
  files actually left on disk.
- GPU off sign-in warning. Turning `gpu_acceleration` off starts a separate
  WebView2 profile, which begins signed out. Rusty Muse now logs that fact on every
  start in that mode and shows one toast the first time the profile is created,
  so the fresh sign-in is expected rather than surprising. On by default, so
  nothing changes for anyone who leaves the setting alone.
- Documentation. `README.md` is the final reader document: install including
  SmartScreen, hotkeys, tray behaviour, the measured weight ladder, the config
  reference, log location, the approved click script exception and the known
  limits. `TESTING.md` is now the v1 acceptance script and carries the frozen
  regression bar with the 2026-12-11 measurements, the gate history, and the
  Windows notification settings check that must pass before a missing toast is
  called a failure. `AGENTS.md` records the standing build, token, file and
  release rules.
- No behaviour proven at the Stage A gate changed in this version.

## [0.1.3] - link clicks, numbered downloads, toast proof

Fixes three findings from the SAM_11 0.1.2 gate.

- External links. On 0.1.2 a normal click and a Ctrl+click on a github.com link
  did nothing and logged nothing, while right-click then open in new window
  reached the WebView2 handler and opened the browser, so muse.ai's own script
  swallows the click before WebView2 sees a navigation. Samer approved this one
  narrow exception to the no-injection rule: a capture-phase click listener,
  registered as a document-creation script, forwards a plain http or https
  anchor click whose host is outside the allowlist to `window.open`, which the
  existing handler turns into the default browser. It reads no page content,
  writes nothing to the DOM, sends nothing anywhere other than that
  `window.open`, runs once however often it is registered, and leaves
  allowlisted links, same-page anchors, other schemes and anchor-less clicks
  alone. Registration and injection log success or failure.
- Download numbering. On 0.1.2 the second `download-test.txt` overwrote the
  first and the log showed the same target twice: the live path only asked
  whether the file existed when the download started, so two starts could pick
  the same name. Targets are now reserved in the process before the file exists,
  still numbered around files already on disk, and the WebView2 default path is
  logged next to the chosen one.
- Toasts. The toast call's own result was never logged, so nothing on SAM_11
  could say whether Windows accepted it. `notification shown` or
  `could not show notification` is now logged for every toast, the download
  completion one and the screenshot one alike.

## [0.1.2] - external links and download names

Fixes two 0.1.1 gate failures, both handled below Tauri, on the CoreWebView2
itself.

- External links. On SAM_11 a github.com link inside the window did nothing and
  no blocked line appeared in the log, so the click never reached Tauri's
  navigation or new-window handlers. A `NewWindowRequested` handler now logs
  every request origin only; allowlisted URIs open in the existing window and
  the rest go to the default browser with the result logged. WebView2 never
  creates a window of its own. A two second URI dedupe keeps one click from
  opening the browser twice when the Tauri fallback also fires.
- Download names. muse.ai serves attachments as blob URLs, so the URL has no
  file name and 0.1.1 always saved `download`, `download (1)`. A
  `DownloadStarting` handler now takes the name from `ContentDisposition`, then
  from WebView2's suggested `ResultFilePath`, then from the URL, cleans it the
  same way and saves with the existing numbered-copy rule. The completion and
  failure toasts follow the download operation state.
- The Tauri `on_download` path was replaced by the direct handler so a file can
  never be saved twice. The Tauri `on_new_window` path was removed for the same
  reason; `on_navigation` stays as a fallback and shares the dedupe.

## [0.1.1] - Meta sign-in inside the window

Fixes the 0.1.0 gate failure where the window stayed black and the sign-in flow
opened in the default browser.

Changed:

- Navigation allowlist now includes `facebook.com`, `meta.com` and
  `instagram.com` and their subdomains, so the Meta account sign-in completes
  inside the Rusty Muse window. `facebook.com` came from the blocked origin in the
  0.1.0 log (`https://www.facebook.com`); `meta.com` and `instagram.com` are the
  account pages the same flow can reach after the Facebook step. Every other
  host still opens in the default browser and blocked origins are still logged
  origin only.
- Unit tests cover the three new hosts and the lookalikes
  `facebook.com.example.com`, `notfacebook.com` and `meta.com.example.com` as
  blocked.

## [0.1.0] - prototype gate

First build, made to prove the risky parts on the target machine before anything
else is added.

Added:

- Tauri 2 shell (Rust) around muse.ai in the system WebView2 runtime, one window,
  standard Windows title bar, minimum size 900x600.
- Tray icon with Open Rusty Muse, Screenshot to clipboard, Keep ready, Start with
  Windows, Open Downloads folder and Quit Rusty Muse. Left click toggles show and hide.
  Closing with X hides to the tray and shows a one time notification explaining
  where Rusty Muse went and how to quit.
- Show and hide hotkey `Ctrl+Alt+M`, falling back to `Ctrl+Shift+M` and then
  `Ctrl+Alt+Space`, and a notification naming the combination that registered.
- Screenshot hotkey `Ctrl+Alt+S`, falling back to `Ctrl+Shift+S`, capturing the
  primary screen to the clipboard as a bitmap and then summoning the window.
- Weight ladder: visible, hidden and suspended (invisible controller, low memory
  target, `TrySuspend`), hidden and destroyed after the threshold (default 30
  minutes, configurable), and quit with nothing resident.
- `Keep ready` toggle that prevents destruction, and a first summon after
  destruction that recreates the window on the same profile.
- Single instance: a second launch summons the running window, including from
  the hidden or destroyed state.
- Dedicated WebView2 profile at `%LOCALAPPDATA%\com.samer.musewrapper\webview2`,
  so sign-in and remembered permissions survive restarts, tray hides and
  recreation.
- Permission decisions in Rust through WebView2's permission request event:
  microphone, camera and notifications allowed for muse.ai only, geolocation and
  clipboard reads denied, everything else left at the WebView2 default.
- HTML5 drag and drop from Explorer by turning off Tauri's native drag handler,
  and a working attach picker through the normal Windows file picker.
- Downloads to the Downloads folder with the site's file name and numbered
  copies on collision, plus a completion toast.
- Navigation policy: muse.ai and subdomains stay in the window, everything else
  opens in the default browser, blocked origins logged without paths.
- Offline page with a retry link when muse.ai cannot be reached at startup.
- One JSON config file with safe defaults, and one rotating log of 1 MB per file
  with at most five files.

Known limits in this build:

- Unsent drafts, in-flight uploads and running voice recordings cannot be
  detected from the shell without page injection, so the hidden threshold can
  destroy a page in the middle of one. The threshold and Keep ready are the only
  protections.
- The installer is unsigned, so SmartScreen warns on first run.
- Everything in this list is compiled and packaged by GitHub Actions; the
  behaviour on the target machine is proven by the test script in TESTING.md.
