# Testing Rusty Muse on Linux (beta)

This checklist is for a volunteer with a real Linux desktop. Rusty Muse on
Linux is a beta: the GitHub Actions ubuntu job proves that the same source
compiles, passes clippy with warnings denied, passes the unit tests and
packages a `.deb` and an `.AppImage`. Nothing below has been through a real
Linux desktop session yet. Your results are the first evidence it works.

Rusty Muse is an unofficial open source wrapper for
[muse.ai](https://muse.ai). It is not made by, endorsed by or affiliated with
muse.ai or Meta.

## What you need

- A Debian, Ubuntu or Linux Mint machine (for the `.deb`) and, if you can, a
  second distribution such as Fedora or Arch (for the AppImage). The builds
  are made on Ubuntu 22.04 and need glibc 2.35 or newer (`ldd --version`
  prints it).
- The direct Linux assets from the
  [beta prereleases page](https://github.com/sameraskar/Rusty-Muse/releases?q=prerelease%3Atrue):
  `Rusty-Muse-1.2.0-beta.23-Linux-x64.deb` and
  `Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage` (note: `1.2.0-beta.1` through
  `1.2.0-beta.20` predate the `beta.21` Linux compositing/layout/recovery fix,
  and `1.2.0-beta.22`/`beta.23` add tray/desktop Safe Mode reachability and
  pre-1.2.0 audit fixes, so run the retest steps below on `1.2.0-beta.23` or
  newer).
- The checklist remains a real desktop test. The CI package and test results
  do not settle the download filename, no-tray GNOME or X11 AltGr checks.
- Note your distribution, version, desktop environment and session type:
  `echo $XDG_SESSION_TYPE` prints `x11` or `wayland`.
- Run the X11 steps and the Wayland steps separately where a session type is
  named. Where a step cannot work on Wayland, this document says so: mark it
  as a documented limit, not a failure, and check that the app did not crash
  and logged the reason.

## Install

### The .deb

1. Install it:
   `sudo apt install ./Rusty-Muse-1.2.0-beta.23-Linux-x64.deb`.
2. The package must install with no missing dependency prompt on a fresh
   Ubuntu with a desktop session. Declared dependencies: `libwebkit2gtk-4.1-0`,
   `libgtk-3-0`, `libayatana-appindicator3-1`, `librsvg2-2`.
3. Start **Rusty Muse** from your applications menu. On GNOME, check the
   launcher shows the name Rusty Muse and the app icon, not a generic gear.
4. `dpkg -L <package>` should list the desktop entry under
   `/usr/share/applications/` and icons under `/usr/share/icons/`.

### The AppImage

1. Run `chmod +x Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`.
2. Run `./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`.
   If it refuses with a FUSE error, install `libfuse2` (Ubuntu 22.04 and
   later) or run it with `--appimage-extract-and-run`.
3. The same window and tray icon appear as with the `.deb`.

## Checklist

Write Pass, Fail or Limit in the result column, with a note where something
differs. Do not edit the steps to make them pass; a fail is useful.

### 1. First start and sign-in

| Step | Expect | Result |
| --- | --- | --- |
| Start the app on X11 | Window opens on muse.ai, title says Rusty Muse | |
| Sign in with email, confirmation code and authenticator | Sign-in completes inside the window, no external browser window opens | |
| Wayland with the proprietary NVIDIA driver: start with no variables set (`env -u GDK_BACKEND -u WEBKIT_DISABLE_DMABUF_RENDERER -u WEBKIT_DISABLE_COMPOSITING_MODE -u __NV_DISABLE_EXPLICIT_SYNC ./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`) | Window opens on muse.ai and renders cleanly with no black bands and no resets. The log contains `Wayland NVIDIA workaround applied: __NV_DISABLE_EXPLICIT_SYNC, WEBKIT_DISABLE_DMABUF_RENDERER, WEBKIT_DISABLE_COMPOSITING_MODE`. On X11, with `GDK_BACKEND=x11`, or on a non-NVIDIA driver no workaround line appears | |

### 2. Persistence

| Step | Expect | Result |
| --- | --- | --- |
| Quit from the tray and start again | Still signed in, last chat restored | |
| Check `~/.config/com.samer.musewrapper/config.json` | File exists with the same keys and defaults as Windows (see README) | |
| Check `~/.local/share/com.samer.musewrapper/webkit-profile` | Profile folder exists and is reused on restart | |
| Check `~/.config/com.samer.musewrapper/logs/muse.log` | Lifecycle lines only, no page content, no full URLs | |
| Change zoom (`Ctrl+=`), quit, restart | Zoom is kept | |

### 3. Tray and close to tray

| Step | Expect | Result |
| --- | --- | --- |
| Right click the tray icon | Menu items match Windows: Open Rusty Muse, Screenshot to clipboard, Enable destroy, Start with desktop, Download complete dialog, Zoom, Check for updates, Check for updates automatically, Save log for support, Open Downloads folder, Destroy now, Open connection link, Restart in safe mode (Linux only), Rusty Options, Kill Switch (Confirm; 2x Emergency Stop), Quit Rusty Muse | |
| Close the window with X | App keeps running, stays in the tray | |
| Left click the tray icon (AppIndicator) | Under AppIndicator on Linux, left-clicking opens the tray menu (unlike Windows where it toggles visibility). Use **Open Rusty Muse** or `Ctrl+Alt+M` on X11 to show/hide | |
| On GNOME without the AppIndicator extension | Intended behaviour (checked via D-Bus `StatusNotifierWatcher` at startup), pending this hardware check: no tray icon appears, the log notes no `StatusNotifierWatcher` on D-Bus, the app still opens a working window, closing the window quits the app instead of hiding it, and on X11 `Ctrl+Alt+M` only brings the window forward | |

### 4. Hotkeys

Run on X11 first, then on Wayland.

| Step | Expect | Result |
| --- | --- | --- |
| X11: `Ctrl+Alt+M` | Hides and shows the window | |
| X11: `Ctrl+Alt+S` | Primary screen goes to the clipboard, window comes forward, paste with `Ctrl+V` shows it | |
| Wayland: start the app | No crash. The log records that hotkey registration was unavailable and the app keeps running with tray and window | |
| Both: zoom keys `Ctrl+=`, `Ctrl+-`, `Ctrl+0` with the window focused | Page zoom steps and resets | |
| X11 with a German layout: focus the window and type `@`, `{` and `}` with AltGr (AltGr+Q, AltGr+7, AltGr+9) | The characters appear in the page and page zoom does not change | |

### 5. Dictation, attach, drag and drop

| Step | Expect | Result |
| --- | --- | --- |
| Use dictation on muse.ai | Microphone permission is granted for muse.ai, dictation records | |
| Attach a file with the site's file picker | Native file picker opens, chosen file attaches | |
| Drag a file from the file manager onto the window | File attaches | |

### 6. Screenshot to clipboard

| Step | Expect | Result |
| --- | --- | --- |
| X11: `Ctrl+Alt+S` | Screenshot reaches the clipboard and pastes into an image tool | |
| Wayland: `Ctrl+Alt+S` | Graceful failure: no crash, log names the Wayland restriction, app keeps running. Documented limit | |

### 7. Downloads

| Step | Expect | Result |
| --- | --- | --- |
| Download a file from muse.ai (a chat attachment) | Saved to `~/Downloads` with the name muse.ai sends for the file, not a bare `download` | |
| Download the same file again | Saved as a numbered copy, nothing overwritten | |
| Wait for the finish | Desktop notification appears (needs a running notification daemon) | |

### 8. Partner links and external links

| Step | Expect | Result |
| --- | --- | --- |
| Click a plain external link in a chat | Opens in the default browser, chat and draft untouched | |
| Open a facebook.com, meta.com or instagram.com page link from a chat | Opens in the default browser, chat and draft untouched | |
| Sign-in flow navigation | Stays inside the app window | |
| Open a muse.ai link inside a chat | Stays inside the app | |

### 9. Enable destroy, off and on

**Enable destroy** is off by default, for new installs and upgraders, the
same as Windows.

Off:

| Step | Expect | Result |
| --- | --- | --- |
| Fresh config or default start, tray **Enable destroy** | Unchecked, **Destroy now** greyed out | |
| Type a draft and attach a file, hide to tray with `Ctrl+Alt+M` | Draft and attachment survive while the tray icon is resident, even after the hidden threshold | |
| Summon with `Ctrl+Alt+M` | Same page, draft and attachment still there | |

On:

| Step | Expect | Result |
| --- | --- | --- |
| Tick **Enable destroy** in the tray | Setting saved as `destroy_enabled: true` in the config | |
| Hide to tray and wait past the hidden threshold (set `hidden_threshold_minutes` to 1 to shorten the wait) | WebView is destroyed, small Rust shell and tray icon remain | |
| **Destroy now** while hidden | Destroys immediately | |
| Summon with `Ctrl+Alt+M` | Last chat reloads, signed in; draft is gone (expected) | |
| Untick and restart | Destroy stays off, **Destroy now** greyed again | |

### 10. Autostart

| Step | Expect | Result |
| --- | --- | --- |
| Fresh start | No entry in `~/.config/autostart/`; autostart off by default | |
| Tick **Start with desktop** in the tray | Entry appears in `~/.config/autostart/` | |
| Log out and back in | App starts hidden in the tray | |
| Untick | Entry removed | |

### 11. Memory figures to measure

Rusty Muse makes no memory claims for Linux until these are measured on real
hardware. Please fill in what your system reports. Use `ps` or your desktop
monitor. Report `RSS` and `PSS` if you can (`smem` or
`/proc/<pid>/smaps_rollup`); say which tool you used.

| State | How to reach it | Your measurement |
| --- | --- | --- |
| Visible, resting, one chat loaded | Fresh start, 2 minutes idle | RSS: PSS: processes: |
| Hidden in tray, Enable destroy off | `Ctrl+Alt+M`, wait 2 minutes | RSS: PSS: CPU: processes: |
| Destroyed shell, Enable destroy on | Tick Enable destroy, set threshold to 1 minute, hide, wait 2 minutes | RSS: processes: |
| Summon from destroyed | `Ctrl+Alt+M` after threshold, count seconds until chat is visible | seconds: |
| AppImage size on disk | `ls -l` the AppImage | bytes: |
| Installed deb size | `dpkg-query -s <package>` Installed-Size | KB: |

### 12. Crash rebuild and single instance

| Step | Expect | Result |
| --- | --- | --- |
| Start the app a second time | The existing window comes forward, no second instance | |
| Kill the WebKit web process while the window is visible (`pkill -f WebKitWebProcess`) | Window rebuilds on the last chat | |
| Hide to tray, kill the web process | Rebuilds without stealing focus; summon shows the last chat | |

### 13. Owner machine tests for 1.2.0-beta.5 on Linux

The Linux counterparts of the beta.5 checks in `TESTING.md`. Run the
computer use rows on X11; on Wayland computer use is refused by design.

| Step | Expect | Result |
| --- | --- | --- |
| beta.5-L1 (X11 identity): add `gnome-terminal-server` (or another executable whose name is longer than 15 characters) to the computer use denylist, focus that app, and ask the AI for one click | The click is refused as a denied app: the foreground name comes from `/proc/<pid>/exe`, not the 15-byte `comm` | |
| beta.5-L2 (own-window refusal, X11): with **Rusty Options** focused, ask the AI for a click and a `computer_screenshot` | Both are refused and audited | |
| beta.5-L3 (parent-death signal): with the tunnel **Ready**, run `pgrep -a cloudflared`, then `kill -9` the Rusty Muse process and run `pgrep -a cloudflared` again | First run lists one `cloudflared` from the Rusty Muse `tunnel/` folder; after the `kill -9` none is left | |
| beta.5-L4 (stale cleanup): start a `cloudflared` of your own from another folder, then start Rusty Muse | Your own `cloudflared` keeps running after Rusty Muse starts; Rusty Muse ends only a `cloudflared` whose executable is inside its own `tunnel/` folder | |
| beta.5-L5 (AppImage update from beta.4 with tunnel): on the `1.2.0-beta.4` AppImage with the tunnel **Ready**, accept the update to `1.2.0-beta.5`, then run `pgrep -a cloudflared` after the restart | The installed beta.4 updater does not stop the tunnel and writes no reconnect marker. At the first beta.5 start, `cleanup_stale` ends any `cloudflared` left running from Rusty Muse's own `tunnel/` folder. No **Tunnel reconnect needed** popup appears. The tunnel was enabled, so it starts again with a new Connector URL and a new token, and `pgrep -a cloudflared` lists at most that one process. The popup path is tested in beta.6-L1 | |
| beta.5-L6 (`.deb` notice): on the `.deb`, run **Check for updates** with a newer beta published | The popup button reads **Download release** and opens the release page; nothing installs and the tunnel is not stopped | |
| beta.5-L7 (config mode): run `stat -c %a ~/.config/com.samer.musewrapper/config.json` after changing any setting | Prints `600` | |
| beta.5-L8 (download name): download a file named `Zoë.pdf` | Saved as `Zoë.pdf` in `~/Downloads`, the app keeps running | |

### 14. Owner machine tests for 1.2.0-beta.6 on Linux

The Linux counterparts of the beta.6 checks in `TESTING.md`. An update from
`1.2.0-beta.5` is the first one that runs the stop, marker and reconnect
popup path.

| Step | Expect | Result |
| --- | --- | --- |
| beta.6-L1 (AppImage update from beta.5 with tunnel): on the `1.2.0-beta.5` AppImage with the tunnel **Ready**, accept the update to `1.2.0-beta.6`, run `pgrep -a cloudflared` after the restart, then press **Start tunnel now** | The tunnel and MCP server stop before the download, `pgrep -a cloudflared` finds nothing after the restart, the **Tunnel reconnect needed** popup shows once, and **Start tunnel now** shows a new Connector URL and a masked token. The next start shows no popup | |
| beta.6-L2 (download child ends with the app): quit Rusty Muse, delete `~/.local/share/com.samer.musewrapper/tunnel`, start it and press **Enable tunnel**, and while the first `cloudflared` download runs, `kill -9` the Rusty Muse process. Run `pgrep -a curl; pgrep -a wget`, then start Rusty Muse and enable the tunnel again | No `curl` or `wget` is left after the `kill -9`. The next download completes and the tunnel reaches **Ready** | |
| beta.6-L3 (kill switch twice with a `pkexec` process): ask the AI to run one elevated command that keeps running, confirm the polkit prompt, trigger the kill switch twice, then run `ps -eo pid,stat,comm \| grep pkexec` | If the elevated process survives, both notifications and both audit lines report it. After it has exited and the kill switch is pressed once more, no `pkexec` with state `Z` is left and nothing is reported | |

### 15. Owner machine tests for 1.2.0-beta.7 on Linux

The Linux counterparts of the beta.7 checks in `TESTING.md`. Results are
recorded only after the owner runs them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.7-L1 (AppImage update from beta.6 with tunnel): on the `1.2.0-beta.6` AppImage with the tunnel **Ready**, accept the update to `1.2.0-beta.7`, run `pgrep -a cloudflared` after the restart, then press **Start tunnel now** | The tunnel and MCP server stop before the download, `pgrep -a cloudflared` finds nothing after the restart, the **Tunnel reconnect needed** popup shows once, and **Start tunnel now** shows a new Connector URL and a masked token | |
| beta.7-L2 (stale part file removed): quit Rusty Muse, delete `~/.local/share/com.samer.musewrapper/tunnel`, start it and press **Enable tunnel**, `kill -9` Rusty Muse during the first download, run `ls ~/.local/share/com.samer.musewrapper/tunnel`, then start Rusty Muse again | The next start removes the stale `.part` file, the next download completes and the tunnel reaches **Ready** | |
| beta.7-L3 (kill switch reports a stuck process): ask the AI to run one elevated command that keeps running, confirm the polkit prompt, trigger the kill switch | On `1.2.0-beta.8` or newer, if the process survives, the notification and the audit line count and name its PID (`beta.7` logged counts only). Once it has exited and the kill switch is pressed again, nothing is reported | not run |
| beta.7-L4 (X11, approved click lands in the approved app): on an X11 session with computer use at `ask_every_action`, ask the AI for one click in gedit and press **Allow** without touching anything else | The click lands in gedit and the audit log has an `allowed` line. If it is refused with "the foreground app changed after the approval" or "input aimed at Rusty Muse itself", record the exact audit line | |

### 16. Owner machine tests for 1.2.0-beta.8 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.8-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.8-L1 (AppImage update from beta.7 with tunnel): on `1.2.0-beta.7` AppImage with the tunnel **Ready**, accept update to `1.2.0-beta.8` | Tunnel and MCP server stop before install, `pgrep -a cloudflared` finds nothing after restart, **Tunnel reconnect needed** popup shows once | not run |
| beta.8-L2 (P-01 dropped tokens audited at load): create a side-chat token at `trusted_chat`, quit, lower level in `~/.config/com.samer.musewrapper/config.json`, start `1.2.0-beta.8` | No token listed and `audit.log` contains `drop_trusted_chats` with the count | not run |
| beta.8-L3 (P-02 surviving PID named): run `pkexec` keeping a process alive, press kill switch | Notification and `audit.log` count and name the surviving PID | not run |

### 17. Owner machine tests for 1.2.0-beta.9 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.9-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.9-L1 (AppImage update from beta.8 with tunnel): on `1.2.0-beta.8` AppImage with tunnel **Ready**, accept update to `1.2.0-beta.9` | Tunnel and MCP server stop before install, `pgrep -a cloudflared` finds nothing after restart, **Tunnel reconnect needed** popup shows once | not run |
| beta.9-L2 (`computer_run_command` with Rusty Muse foreground, X11): keep Rusty Muse chat focused and run a non-elevated command at `trusted_chat` | Command runs while Rusty Muse is focused; clicks on Rusty Muse stay refused | not run |
| beta.9-L3 (Q-03 elevated `pkexec` with quotes/parens): ask AI to run `pkexec sh -c "echo \"hi\" && (id)"` | Not blocked by Windows `cmd.exe` batch refusal; follows `elevated_policy` and polkit prompt | not run |

### 18. Owner machine tests for 1.2.0-beta.10 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.10-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.10-L1 (F-07 X11 non-US layout typing): on an X11 German QWERTZ or French AZERTY layout, type `@`, `/`, `{`, `}` via `computer_type_text` | Characters match active layout via XKB + AltGr/Shift | not run |
| beta.10-L2 (F-01 / F-04 symlink & dotfile enforcement): create a dangling symlink and a symlink to `.env` inside a grant, set `show_dotfiles: false`, call `fs_list_dir`, `fs_read_file`, and `fs_write_file` | Dangling symlink write fails; symlink to `.env` or dotdir hidden and refused | not run |
| beta.10-L3 (F-09 `0600` log permissions): start Rusty Muse, trigger one audit entry, save a support zip, run `stat -c '%a %n'` on `muse.log`, `audit.log`, and the zip | All three report `600`, and zip excludes `audit.log` | not run |
| beta.10-L4 (F-13 parallel same-URL downloads): start two concurrent downloads of the same URL and cancel the second | Only the second download's filename reservation is released; first finishes intact | not run |

### 19. Owner machine tests for 1.2.0-beta.11 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.11-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.11-L1 (A10-01 grant-root symlink swap): grant `~/work`, remove it, symlink `~/work -> ~/.ssh`, call `fs_read_file` on `authorized_keys`; also add `/etc` to `config.json` `allowed_folders` and restart | Symlinked grant root is refused at runtime; `/etc` is stripped on load and refused at runtime | not run |
| beta.11-L2 (A10-04 X11 Latin-1 & active XKB group): on an X11 German QWERTZ or French AZERTY layout (including as XKB group 1 when US is group 0), type `äöüßé€@/{}` via `computer_type_text` into `xterm` or `alacritty` | Physical Latin-1 and AltGr keys match the active XKB group without falling back to GTK-only `Ctrl+Shift+U` | not run |
| beta.11-L3 (A10-05 kill switch during `pkexec`): request an elevated command so polkit prompts, trigger Kill Switch, then authenticate polkit | Post-kill abort logs and audits the surviving elevated PID and raises a desktop notification | not run |
| beta.11-L4 (A10-06 / A10-07 tunnel error retry & modal write serialization): kill `cloudflared` and check Rusty Options; with `file_approval_default: ask`, send two concurrent `fs_write_file` requests | Tunnel shows **Error** with **Enable tunnel** direct retry button; second write fails fast without opening a nested GTK dialog | not run |

### 20. Owner machine tests for 1.2.0-beta.12 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.12-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.12-L1 (A11-01 trailing-slash & ancestor symlink grant): symlink `~/work -> ~/.ssh` and add `~/work/` (with trailing slash) to `config.json`; also grant `~/parent/work`, remove `~/parent`, symlink `~/parent -> ~/other`, and call `fs_read_file` | Both trailing-slash symlink and ancestor-symlinked grant fail closed at config load and at runtime | not run |
| beta.12-L2 (A11-02 atomic approval burst serialization): fire simultaneous `fs_write_file` (`approval_default: ask`) and `computer_run_command` (`ask_every_action`) requests | Exactly one GTK approval dialog opens; simultaneous requests return the busy refusal immediately without stacking dialogs | not run |
| beta.12-L3 (New Rusty Muse icon set on Linux): install the `.deb` and run the AppImage; inspect launcher, window switcher, 16px panel/tray icon, and `dpkg -L muse-wrapper` | All 6 hicolor icon sizes (`16x16`, `32x32`, `64x64`, `128x128`, `256x256@2`, `512x512`) show the new black-background orange-red `R` with Muse face, crisp at 16px with transparent corners | not run |

### 21. Owner machine tests for 1.2.0-beta.13 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.13-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.13-L1 (AppImage update from beta.12 and icon parity): accept the signed update from `1.2.0-beta.12` AppImage to `1.2.0-beta.13` (or install the `beta.13` `.deb`) and verify launcher, window, and 16px tray icons | Signed update installs cleanly, tunnel reconnect popup appears once if tunnel was active, and all 6 hicolor icon sizes render crisply | not run |

### 22. Owner machine tests for 1.2.0-beta.14 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.14-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.14-L1 (Animated RM icon startup morph and static Design 2 packaging): launch `.deb` and AppImage on a desktop with AppIndicator; inspect startup morph on tray and taskbar/window, 16px/32px readability, and `dpkg -L muse-wrapper` hicolor icons | Startup morphs Design 1 to Design 2 over ~1s and settles on Design 2; all 6 hicolor icon sizes (`16x16` to `512x512`) and `.desktop` launcher show static Design 2; note whether desktop AppIndicator delivers hover events | not run |
| beta.14-L2 (Stock GNOME without AppIndicator extension): launch on GNOME without `StatusNotifierWatcher` | No crash on startup or hourly timer; tray swaps are skipped cleanly and window icon swaps stay best effort | not run |
| beta.14-L3 (Options toggle, GTK reduced motion and destroyed-to-tray): turn off **Animate tray and taskbar icon** in **Rusty Options**, test with `gtk-enable-animations = false`, and test **Destroy now** with animation on | Toggle off and GTK reduced motion hold static Design 2; destroyed-to-tray pauses window swaps cleanly and Quit stops without hanging | not run |

### 23. Owner machine tests for 1.2.0-beta.15 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.15-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.15-L1 (Package display name and `.deb` upgrade): install `Rusty-Muse-1.2.0-beta.15-Linux-x64.deb` over an existing pre-`beta.15` `muse` `.deb` (or fresh); run `dpkg -s rusty-muse` and inspect desktop launcher | `rusty-muse` cleanly replaces the legacy `muse` beta package without file conflicts, keeps `~/.config/com.samer.musewrapper` intact, and launcher displays **Rusty Muse** | not run |
| beta.15-L2 (AppImage desktop entry and icon consistency): inspect AppImage desktop entry (`--appimage-extract`) and open **Rusty Options** | AppImage `.desktop` shows `Name=Rusty Muse` (not `Muse`), and main + **Rusty Options** windows display Design 2 cleanly | not run |

### 24. Owner machine tests for 1.2.0-beta.16 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.16-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.16-L1 (Transparent RM icon on dark and light panels): install `.deb` or run AppImage; inspect hicolor icons (`dpkg -L rusty-muse`), launcher, tray icon and taskbar/window icon on both dark and light desktop themes | Zero black background box on any icon size (`16x16` to `512x512`); copper RM line work and dot eyes read clearly on both dark and light panels, and launcher shows `Name=Rusty Muse` | not run |
| beta.16-L2 (2200 ms startup morph and reduced motion): watch startup morph on a desktop with AppIndicator, test **Animate tray and taskbar icon** toggle in **Rusty Options**, and test `gtk-enable-animations = false` | Morph runs smoothly over ~2.2 seconds (`2200 ms`) and settles on transparent Design 2; toggle off and GTK reduced motion hold static transparent Design 2 cleanly with no crash on stock GNOME without tray | not run |

### 25. Owner machine tests for 1.2.0-beta.17 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.17-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.17-L1 (Tunnel persistence across update and restart): enable MCP bridge + built-in tunnel, update AppImage from `beta.16` to `beta.17` (or quit and relaunch), then test Stop tunnel + relaunch | Enabled tunnel restarts automatically with rotated URL and token and shows the reconnect popup once without clearing `tunnel_enabled`; disabled tunnel stays disabled across restart | not run |
| beta.17-L2 (No-tray stock GNOME clean teardown): with bridge active on stock GNOME without `StatusNotifierWatcher`, close the main window | App quits cleanly and stops `cloudflared` and local MCP listener with no orphaned process | not run |

### 26. Owner machine tests for 1.2.0-beta.18 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.18-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.18-L1 (Persistent bearer token and `0600` secret files): enable MCP bridge, check `~/.config/com.samer.musewrapper/bridge-token.secret` permissions (`0600`), quit and relaunch | Same 64-char hex bearer token persists across restart; `config.json` contains no bearer token; **Rotate token** rejects old token and accepts new token | not run |
| beta.18-L2 (Stable Cloudflare named tunnel endpoint): save hostname + tunnel token in **Rusty Options**, verify `tunnel-token.secret` mode `0600` and `/proc/<pid>/cmdline` of `cloudflared` carries no token, quit and relaunch | Same `https://<hostname>/mcp` URL and bearer token survive restart and AppImage update without opening the reconnect popup | not run |
| beta.18-L3 (Kill switch revokes bearer and keeps stable endpoint): trigger and confirm Kill Switch, verify `cloudflared` stops, re-enable bridge and check bearer token | Old bearer token is rejected (`401`), new token is active, and `tunnel_hostname` + `tunnel-token.secret` remain stored | not run |

### 27. Owner machine tests for 1.2.0-beta.19 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.19-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.19-L1 (Quick-tunnel URL-only handoff after restart or AppImage update): enable quick tunnel, restart or update AppImage, click **Copy URL** in handoff popup | Popup displays only `https://<slug>.trycloudflare.com/mcp` (no token) and `Paste this link to Mira. Token unchanged, do not paste token.`; clipboard receives URL only; persistent bearer token stays unchanged | not run |
| beta.19-L2 (Optional auto-copy toggle and hidden Ready notification click): confirm auto-copy defaults off; enable it and test hidden launch notification click (and tray **Open tunnel link**) | Auto-copy copies URL only (never token); notification body contains no token and no URL; clicking the notification opens the URL handoff popup | not run |
| beta.19-L3 (Stable named endpoint and disabled tunnel stay quiet): test hide/show tray resident, stable named endpoint, and disabled tunnel restart | Hide/show keeps URL unchanged with no handoff; stable endpoint skips popup/auto-copy/notification; disabled tunnel stays disabled with zero `cloudflared` | not run |

### 28. Owner machine tests for 1.2.0-beta.20 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.20-Linux-x64.AppImage` or `.deb` and record results
only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.20-L1 (Options field blur fix and plain-word connection choices): open **Rusty Options**, paste into **Access code** and **Public hostname**, click another field while a connection poll runs | No leading character is dropped or overwritten; choices 1 and 2 show plain words without jargon; existing permanent endpoint users see no access code prompt | not run |
| beta.20-L2 (Connect once with the cloud on fresh profile): enter beta access code, click **Connect once**, verify `tunnel-token.secret` mode `0600` and `install_id` in `config.json`, quit and relaunch | Provisions permanent subdomain cleanly, returns to **Ready** on restart with no reconnect popup and no link paste | not run |
| beta.20-L3 (Private quick connection popup and disabled persistence): switch to **Private quick connection**, restart, then turn connection off and restart | Quick restart popup shows link-only copy + **Connect once with the cloud** tip; turning connection off stays **Off** across restart with zero `cloudflared` and `install_id` preserved | not run |

### 29. Retest for 1.2.0-beta.21 (Stivan `u/stivanpacios`, CachyOS KDE Wayland AppImage)

All rows below are **not run**. This section is the exact retest checklist for
the CachyOS KDE Plasma Wayland AppImage rendering and reset-loop fix before any
stable `1.2.0` merge.

#### Terminal output capture command

Run `Rusty-Muse-1.2.0-beta.21-Linux-x64.AppImage` plain (with no manual
`GDK_BACKEND` or `WEBKIT_*` environment variables) while capturing terminal
output to a file:

```sh
chmod +x Rusty-Muse-1.2.0-beta.21-Linux-x64.AppImage
env -u GDK_BACKEND -u WEBKIT_DISABLE_DMABUF_RENDERER -u WEBKIT_DISABLE_COMPOSITING_MODE -u __NV_DISABLE_EXPLICIT_SYNC \
  ./Rusty-Muse-1.2.0-beta.21-Linux-x64.AppImage 2>&1 | tee ~/rusty-muse-beta21-terminal.log
```

If plain launch still misbehaves on your setup, test Safe Mode directly and
capture a second log:

```sh
./Rusty-Muse-1.2.0-beta.21-Linux-x64.AppImage --safe-mode 2>&1 | tee ~/rusty-muse-beta21-safemode.log
```

#### GPU, driver, session, scale and log reporting commands

Paste the output of these commands alongside your pass/fail results (no
secrets or tokens):

```sh
echo "SESSION=$XDG_SESSION_TYPE DESKTOP=$XDG_CURRENT_DESKTOP WAYLAND=$WAYLAND_DISPLAY DISPLAY=$DISPLAY"
kscreen-doctor -o 2>/dev/null || true
nvidia-smi --query-gpu=name,driver_version --format=csv,noheader 2>/dev/null || true
lspci -nnk | grep -A3 -E 'VGA|3D'
glxinfo -B 2>/dev/null | head -n 25 || true
pacman -Q webkit2gtk-4.1 2>/dev/null || dpkg-query -W libwebkit2gtk-4.1-0 2>/dev/null || rpm -q webkit2gtk4.1 2>/dev/null || true
tail -n 60 ~/.config/com.samer.musewrapper/logs/muse.log
```

#### Checklist (`beta.21-L1` to `beta.21-L8`)

| Step | Expect | Result |
| --- | --- | --- |
| beta.21-L1 (AppImage plain launch): run the plain launch command above with no env overrides | Full muse.ai login page renders cleanly with zero right/bottom black bands and zero constant resets; `muse.log` records `Wayland NVIDIA workaround applied: __NV_DISABLE_EXPLICIT_SYNC, WEBKIT_DISABLE_DMABUF_RENDERER, WEBKIT_DISABLE_COMPOSITING_MODE` (on proprietary NVIDIA Wayland) and `webview signals attached (gdk=...)` | not run |
| beta.21-L2 (Login, typing, scrolling): sign in to muse.ai inside the window, type a prompt, and scroll a chat thread | Typing and scrolling stay responsive with no page resets, blank flashes or input lockups | not run |
| beta.21-L3 (Resize and fractional scaling): drag-resize the window smaller and larger, maximize and restore (note your KDE display scale, e.g. 125% or 150%) | Web content fills 100% of the window at every size with zero black bands or cropped edges | not run |
| beta.21-L4 (Tray): inspect the KDE Plasma tray icon, close the window with X, and reopen from the tray | Tray icon is visible, right-click menu works, closing hides to tray, and **Open Rusty Muse** brings the window back intact | not run |
| beta.21-L5 (Hotkeys and zoom): test `Ctrl+=`, `Ctrl+-`, `Ctrl+0` while focused and test `Ctrl+Alt+M` | Page zoom steps and resets cleanly; if Wayland blocks `Ctrl+Alt+M`, the app logs it gracefully and keeps running without crashing | not run |
| beta.21-L6 (Microphone / dictation): start voice dictation on muse.ai | Microphone permission is granted for `https://muse.ai`, voice input works, and any GStreamer terminal lines are noted honestly | not run |
| beta.21-L7 (Download real filename): download a chat attachment from muse.ai, then download it a second time | First file saves in `~/Downloads` under its real suggested filename (not bare `download`); second saves as a numbered copy | not run |
| beta.21-L8 (Safe Mode and reset-loop cap): verify **Linux safe mode** toggle under **Rusty Options -> Window and memory** and `--safe-mode` launch; optionally run `pkill -f WebKitWebProcess` 3 times inside 30s | `--safe-mode` launches cleanly (software rendering + XWayland when `DISPLAY` is set) while keeping sign-in; 3 rapid web process terminations stop auto-rebuild and show the native GTK3 **Rusty Muse recovery** dialog with **Relaunch in Safe Mode**, **Retry**, **Save log for support** and **Quit** | not run |

### 30. Owner machine tests for 1.2.0-beta.22 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.22-Linux-x64.AppImage` or `.deb` alongside section 29
(`beta.21-L1`..`beta.21-L8`) and record pass or fail only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.22-L1 (Safe Mode reachable without WebKit): right-click tray -> **Restart in safe mode**; on `.deb` installs, also check the desktop launcher context menu **Launch in Safe Mode** | Relaunches Rusty Muse in Safe Mode without opening **Rusty Options** or a terminal, keeping sign-in profile intact. Note: the `.desktop` right-click **Launch in Safe Mode** action is included in the `.deb` package only; AppImage uses the tray **Restart in safe mode** item or `--safe-mode` | not run |
| beta.22-L2 (User `GDK_BACKEND=wayland` recovery wording): trigger 3 rapid WebProcess resets with `GDK_BACKEND=wayland` set in env | Recovery dialog accurately says Safe Mode switches to software rendering and keeps your existing `GDK_BACKEND` override | not run |
| beta.22-L3 (Empty env var treated as unset): launch on Wayland + NVIDIA with `WEBKIT_DISABLE_COMPOSITING_MODE=""` | Empty variable is treated as unset rather than suppressing the scoped NVIDIA workaround | not run |
| beta.22-L4 (Trusted chat token mode `0600` & secret store): create a side-chat token at `trusted_chat` | `config.json` omits plaintext token; `trusted-chat-<id>.secret` is created with mode `0600` | not run |
| beta.22-L5 (Options Bauhaus dark/light theme & keyboard focus): inspect **Rusty Options** in KDE/GNOME dark and light modes | High-contrast copper/charcoal dark and paper/copper light themes, visible focus rings, plain-word connection copy | not run |

### 31. Owner machine tests for 1.2.0-beta.23 on Linux

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage` or `.deb` alongside sections 29
and 30 and record pass or fail only after running them.

| Step | Expect | Result |
| --- | --- | --- |
| beta.23-L1 (Config downgrade prunes `0600` orphan secret): create a side-chat token at `trusted_chat`, quit, set `computer_use.level` to `"off"` in `config.json`, relaunch | `trusted-chat-<id>.secret` is deleted from `~/.config/com.samer.musewrapper/`; `bridge-token.secret` stays untouched | not run |
| beta.23-L2 (`.deb` launcher action and tray label): on `.deb` install, check desktop context menu **Launch in Safe Mode** and tray menu **Open connection link** | `.deb` desktop entry launches `--safe-mode`; tray reads **Open connection link** (not `Open tunnel link`). AppImage uses tray **Restart in safe mode** or `--safe-mode` | not run |
| beta.23-L3 (WebProcess crash rebuild clears flags): trigger WebProcess crash while visible and hidden, then summon via tray/hotkey | Replacement window opens cleanly without stuck hidden state | not run |

## Results

| Area | Passed | Failed | Limit or note |
| --- | --- | --- | --- |
| Install | | | |
| Sign-in and persistence | | | |
| Tray | | | |
| Hotkeys | | | |
| Dictation, attach, drop | | | |
| Screenshot | | | |
| Downloads | | | |
| Links | | | |
| Enable destroy | | | |
| Autostart | | | |
| Memory numbers | | | |
| Crash rebuild, single instance | | | |
| beta.5 checks (section 13) | | | |
| beta.6 checks (section 14) | | | |
| beta.7 checks (section 15) | | | |
| beta.8 checks (section 16) | | | not run |
| beta.9 checks (section 17) | | | not run |
| beta.10 checks (section 18) | | | not run |
| beta.11 checks (section 19) | | | not run |
| beta.12 checks (section 20) | | | not run |
| beta.13 checks (section 21) | | | not run |
| beta.14 checks (section 22) | | | not run |
| beta.15 checks (section 23) | | | not run |
| beta.16 checks (section 24) | | | not run |
| beta.17 checks (section 25) | | | not run |
| beta.18 checks (section 26) | | | not run |
| beta.19 checks (section 27) | | | not run |
| beta.20 checks (section 28) | | | not run |
| beta.21 checks (section 29) | | | not run |
| beta.22 checks (section 30) | | | not run |
| beta.23 checks (section 31) | | | not run |
| Wayland NVIDIA rendering | | | not run on beta.21 |
| AppImage GStreamer lines | | | |

Report the result on the GitHub issue tracker with your distribution,
desktop environment, session type, the commit hash in the artifact name and
the log tail from `~/.config/com.samer.musewrapper/logs/muse.log`.

## If the window is blank white on Wayland

One tester (`u/stivanpacios`) on CachyOS (KDE Plasma, Wayland, proprietary
NVIDIA driver, AppImage, host `webkit2gtk-4.1 2.54.5`) saw a blank white
window that crashed on `1.2.0-beta.1` (`WEBKIT_DISABLE_DMABUF_RENDERER=1` alone
prevented the crash but stayed white; `env GDK_BACKEND=x11
WEBKIT_DISABLE_DMABUF_RENDERER=1 WEBKIT_DISABLE_COMPOSITING_MODE=1` loaded
normally). On `1.2.0-beta.9`, with only DMA-BUF and explicit sync disabled
while accelerated compositing remained enabled, the login page appeared cropped
with right 35 to 40 percent black, a large bottom black band, and constant
resets with no error text.

From `1.2.0-beta.21` on `beta`, Rusty Muse applies four focused Linux fixes
while keeping zero env changes on working popular distros (Ubuntu, Fedora and
Debian KDE/GNOME on Intel, AMD or Nouveau Wayland, and all X11 desktops):

1. **Scoped Wayland + proprietary NVIDIA switches**: when a Wayland session
   and the proprietary NVIDIA driver (`/proc/driver/nvidia/version`,
   `/sys/module/nvidia` or `/sys/module/nvidia_drm`) are detected, Rusty Muse
   sets `__NV_DISABLE_EXPLICIT_SYNC=1`, `WEBKIT_DISABLE_DMABUF_RENDERER=1` and
   `WEBKIT_DISABLE_COMPOSITING_MODE=1` before GTK initializes. Any variable you
   already set in your environment always wins and is never overwritten.
   `GDK_BACKEND=x11` is respected as X11, and `GDK_BACKEND` is never forced on
   a normal launch. On hybrid Intel/AMD + NVIDIA laptops where the `nvidia`
   module is loaded, you can explicitly set any variable to `0` to keep your
   own setting.
2. **Initial size clamping and GTK WebView allocation/scale sync**: initial
   logical window dimensions are clamped inside scaled monitor bounds on Linux,
   and GTK `size-allocate` and `scale-factor` changes keep the WebView widget
   filling 100 percent of its container.
3. **WebProcess reset-loop cap and native GTK3 recovery dialog**: if
   `WebKitWebProcess` exits unexpectedly 3 times within 30 seconds, Rusty Muse
   stops rebuilding in a loop, logs the non-secret renderer diagnostics to
   `muse.log`, and opens a native GTK3 recovery dialog offering **Relaunch in
   Safe Mode**, **Retry**, **Save log for support** and **Quit**.
4. **Opt-in Linux Safe Mode**: launch with `--safe-mode` (or enable **Linux
   safe mode** under **Rusty Options -> Window and memory**) to force software
   rendering plus `GDK_BACKEND=x11` (XWayland fallback when `DISPLAY` is set),
   while keeping your normal sign-in profile. Pass `--no-safe-mode` to override
   a saved safe-mode config for a single test run.

Real-hardware verification of `1.2.0-beta.21` on CachyOS KDE Plasma Wayland is
still pending. If the window is still blank, cropped or resetting on
`1.2.0-beta.21`, run the checks in section 29 and below, and report each
result:

1. Run plain with no variables set and capture terminal output + `muse.log`:

   `env -u GDK_BACKEND -u WEBKIT_DISABLE_DMABUF_RENDERER -u WEBKIT_DISABLE_COMPOSITING_MODE -u __NV_DISABLE_EXPLICIT_SYNC ./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage 2>&1 | tee ~/rusty-muse-beta23-terminal.log`

2. Test Safe Mode directly:

   `./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage --safe-mode 2>&1 | tee ~/rusty-muse-beta23-safemode.log`

3. Report the session, desktop, scale and graphics driver using the commands in
   section 29 (`echo $XDG_SESSION_TYPE $XDG_CURRENT_DESKTOP`, `kscreen-doctor -o`,
   `nvidia-smi`, `lspci -nnk | grep -A3 -E 'VGA|3D'`, `glxinfo -B`).
4. If Safe Mode fails or you want to isolate individual variables, test each
   switch on its own:
   - `env WEBKIT_DISABLE_DMABUF_RENDERER=1 ./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`
   - `env __NV_DISABLE_EXPLICIT_SYNC=1 ./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`
   - `env WEBKIT_DISABLE_COMPOSITING_MODE=1 ./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`
   - `env GDK_BACKEND=x11 ./Rusty-Muse-1.2.0-beta.23-Linux-x64.AppImage`
5. Report whether the `.deb` shows the same behavior as the AppImage.

## Known limits to expect on Linux

- **Wayland global hotkeys**: most Wayland compositors do not allow an app to
  register global keyboard shortcuts. Rusty Muse logs this, keeps running,
  and the tray icon and window still work.
- **Wayland screenshots**: a Wayland client may not read the screen, so
  `Ctrl+Alt+S` fails with a logged reason. Use your desktop's own screenshot
  tool.
- **Tray**: the tray icon needs AppIndicator support on your desktop
  (`libayatana-appindicator3-1` is a package dependency). GNOME Shell needs
  the AppIndicator extension. Where the desktop refuses the tray icon, the
  intended behaviour is that the window still opens and works, closing the
  window quits the app instead of hiding it, and on X11 `Ctrl+Alt+M` only
  brings the window forward. That fallback is pending the no-AppIndicator
  hardware check in section 3.
- **Notifications**: they go through your desktop notification service. With
  no notification daemon running, nothing appears and the log records it.
- **No page suspension**: WebKitGTK has no equivalent of the WebView2
  suspend call. With **Enable destroy** off the page stays alive while
  hidden in the tray. With it on, the webview is destroyed at the hidden
  threshold and the shell stays in the tray.
- **Offline page**: the offline page with its Retry button is part of the
  Windows WebView2 handler. On Linux a failed load shows WebKitGTK's built-in
  error page instead.
- **Tray tooltip**: AppIndicator has no tray tooltip, so the download notice
  on the tooltip is Windows only. Linux gets the download completion
  notification and the download complete dialog instead.
- **Updates**: beta builds default to the `beta` channel (`beta-latest.json`
  on the rolling `beta-channel` prerelease). Signed AppImage builds update in
  place when `APPIMAGE` is set; `.deb` installs cannot self-install and show a
  manual download notice instead. Test both paths during beta hardware checks.
- **Rusty Options & optional MCP bridges**: verify **Rusty Options** opens
  above **Quit Rusty Muse**, syncs toggles with the tray menu, shows file
  access and computer use as `off` by default (zero listeners bound), and
  closes cleanly (window destroyed on close).
- **X11 computer use note**: `computer_type_text` resolves printable ASCII and
  Latin-1 characters through the active XKB keyboard group with Shift/AltGr,
  falling back to `Ctrl+Shift+U` hex input for other Unicode characters
  (hardware check pending). On Wayland, computer use returns an explicit
  restriction error without crashing.
- **Built-in tunnel**: disabled by default (zero download, zero tunnel). When
  enabled in **Rusty Options**, downloads pinned `cloudflared 2026.12.2`
  (~39 MB), verifies SHA-256, and retries health checks for up to 96 seconds
  with DoH fallback, keeping the tunnel alive as **Ready (local lookup delay)**
  if local DNS lags. While enabled it starts again at every launch. The bridge
  bearer token persists in `~/.config/com.samer.musewrapper/bridge-token.secret`
  (mode `0600`) until rotated or revoked by the Kill Switch. Configuring a
  Cloudflare named tunnel in **Rusty Options** (`tunnel-token.secret`, mode
  `0600`, passed via `TUNNEL_TOKEN` env only) keeps `https://<hostname>/mcp`
  fixed across restarts and updates; the quick-tunnel fallback URL still
  changes on every tunnel or app restart.
- **Redesigned update popup & Trusted chat**: since `1.2.0-beta.4`, verify the
  redesigned Update Available / Release Notes popup (`15.5px` body, `21px`
  title, light/dark themes, scroll-only notes), kill switch confirmation
  dialog + 30-minute trust cooldown, and allowed-maximum bridge defaults.
- **AppImage GStreamer lines**: the AppImage may log `appsink` and
  `autoaudiosink` not found even when the host plugins are installed, because
  the bundled runtime can use its own plugin path. On Arch and CachyOS the
  host packages are `gst-plugins-base`, `gst-plugins-good` and, for wider
  codec coverage, `gst-libav`, `gst-plugins-bad` and `gst-plugins-ugly`.
  This is not yet confirmed as a real media failure. Please report whether
  audio, video or the microphone actually fail, whether the `.deb` shows the
  same lines, and the GStreamer lines from the terminal, so it can be
  recorded as a log-only limit or a real bug.
