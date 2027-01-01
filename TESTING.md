# Testing Rusty Muse (Windows)

This is the acceptance script. Anyone can run it on their own Windows machine:
do the steps in order, write the result in the table at the end, and compare
weight against the frozen bar below. It is written for a tester, not a developer:
nothing here needs a command prompt except where it says so.

Current stable release on `main`: `1.1.6` (`Muse_1.1.6_x64-setup.exe`).
Current beta branch: `1.2.0-beta.23` (`Rusty-Muse-1.2.0-beta.23-Windows-x64-setup.exe`).

## Frozen v1 regression bar

Reference measurements, taken on the project owner's test machine (Windows 11
Pro, Intel i5-2400, 8 GB DDR3, hard disk, Radeon HD 6450, 1680x1050) on
2026-12-11 against 0.1.3, and frozen as the bar 1.0.0 must hold. A later run on
that machine that is worse than the limit column is a fail, whatever else passes.
On other hardware, read the functional steps as the test and the numbers as the
reference point: report your own figures next to the limit rather than comparing
them directly.

| Measure | v1 measured | Limit (fail above this) | How to read it |
| --- | --- | --- | --- |
| Visible, resting | 657.7 MB total working set | 780 MB | Task Manager, Details tab, add the Rusty Muse and every msedgewebview2 process, Working set column |
| Hidden and suspended | 310.8 MB private total, 0% CPU | 400 MB, and CPU must read 0 | Same list, Private bytes column, wait 1 minute after hiding |
| Destroyed, shell only | 7.4 MB | 25 MB | One Rusty Muse process left |
| Summon from destroyed | 7 to 10 seconds, still signed in | 20 seconds | Enable destroy ticked, Ctrl+Alt+M with the threshold already elapsed |
| Hidden threshold | 30 minutes | must be 30 after any upgrade | `hidden_threshold_minutes` in the config file |

Function that the bar also covers, all proven on 2026-12-11: sign-in inside the
window with the allowlist `muse.ai`, `facebook.com`, `meta.com`, `instagram.com`;
restart keeps the session; destroy and recreate keeps the session; tray close
and open; `Ctrl+Alt+M` and `Ctrl+Alt+S` on the first candidate; microphone
dictation; file picker and drag and drop; screenshot to the clipboard; external
links open in the default browser on a normal click; downloads save with their
real names and numbered copies.

One item was still unconfirmed on the reference machine: **toast appearance**.
A toast needs a Windows app identity, which an upgraded install can be missing,
so Rusty Muse now logs the real result of every attempt and shows the download
completion as a native dialog whatever the toast does. Read a missing toast
together with that log line, not on its own (see Before you start).

## Gate history

- 2026-12-10, Stage A open: 0.1.0 shipped, window opened black, sign-in escaped
  to the browser on `facebook.com`.
- 2026-12-11, 0.1.1: Meta sign-in allowlist added; sign-in completes inside the
  window.
- 2026-12-11, 0.1.2: links opened in the browser only from the right-click menu,
  and downloads saved as extensionless `download (1)`.
- 2026-12-11, 0.1.3: approved click-forwarding script, reserved download names,
  toast logging. Stage A gate passed; every bar above was measured on this build.
- 1.0.0: Stage B. No behaviour proven at the gate may regress.
- 1.1.3: re-audit closed. **Enable destroy** is off for every install, upgraders
  included.
- 1.1.4: re-audit of 1.1.3 closed. Partner links inside a chat leave through
  clicks as well as new windows; a crash rebuild returns to the last muse.ai
  page, not the home page; a rebuilt hidden window is suspended as soon as it
  has loaded; the download hold and the destroy decision are race hardened.
- 1.1.5: stable base. The address is recorded on every change, so a crash
  rebuild and a summon after a destroy return to the chat on screen; the
  minimized rebuild gets the suspend retry; the reload dialog waits while Rusty Muse
  is out of sight; summon races closed; the log keeps scheme and host only. The
  1.1.5 machine tests below are the gate for this build.

## Owner machine tests for 1.1.2

These are the findings from the full review that a unit test cannot prove. Each
one is a two minute check on this machine; write pass or fail next to the number.

| Check | How | Expected |
| --- | --- | --- |
| 1.1.2-A (B2, B3) | Delete the logs folder, start Rusty Muse | A fresh `muse.log` exists and starts with `Rusty Muse <version> starting` (`Rusty Muse 1.1.5 starting` for this build), before any setup line |
| 1.1.2-B (B1) | Close the window to the tray once, then hide and show it five times, then restart | The "still running" toast appears once in total |
| 1.1.2-C (B10) | Ctrl+click a muse.ai link in the page; then right click, Open in new window | The page you were on stays, and the browser opens the link |
| 1.1.2-D (B12) | Tick **Enable destroy**, set the threshold to 1 minute, hide the window, press Ctrl+Alt+M at 55 seconds | The window comes back and stays: it is not closed a second later. The tighter version is 1.1.3-E |
| 1.1.2-E (B20) | At a display scale above 100 percent, move the window to a corner, quit, start | The window returns to that corner, not the centre |
| 1.1.2-F (B21) | Start Rusty Muse, then shut Windows down from the Start menu | Windows shuts down without waiting more than a few seconds |
| 1.1.2-G (B22) | Click the tray icon while the window is visible but another app has focus | The window hides; clicking again brings it back |
| 1.1.2-H (B24) | Restart Rusty Muse and click a github.com link within the first second of the page appearing | The browser opens the link |
| 1.1.2-I (B23) | Tick **Enable destroy**, start a large download, hide the window, wait past the threshold | The download finishes; the log says the threshold was held for the download, once |
| 1.1.2-J (B17) | Download a file whose name contains `:` and a control character | The saved name has neither, and no character renders differently from its bytes |

## Owner machine tests for 1.1.3

Run these after the steps. Each is two minutes; write pass or fail next to the
number. A unit test cannot prove any of them, and the numbers in brackets are
the audit items they close.

| Check | How | Expected |
| --- | --- | --- |
| 1.1.3-A (migration) | On the 1.1.1 or 1.1.2 install you already have, open the config file before and after updating, and look at `destroy_enabled` | Before: on a 1.1.1 install there is no `destroy_enabled`, only the retired `keep_ready`; on a 1.1.2 install it may be `true`, because 1.1.2's migration wrote it from `keep_ready`. After updating to 1.1.5: `destroy_enabled` is `false`, `destroy_default_applied` is `true`, and **Enable destroy** in the tray is unticked |
| 1.1.3-B (migration, tick kept) | After A, tick **Enable destroy**, quit, start again, and read the config | `destroy_enabled` is still `true`: the one time reset did not run twice |
| 1.1.3-C (fresh install) | Install the current version (1.1.5) on a machine that never ran Rusty Muse, then read the config | `destroy_enabled` is `false`, and the tray shows **Enable destroy** unticked |
| 1.1.3-D (B10 remainder) | Start a draft in a chat, then click an `instagram.com` or `facebook.com` link that opens a new window | The browser opens the link, the chat and the draft stay, and the window shows no partner page |
| 1.1.3-E (B12 race) | **Enable destroy** on and a 1 minute threshold. Watch the log for `destroying the webview`, then press `Ctrl+Alt+M` in that same second. Repeat about 20 times | Every time, a window comes back and stays; none of the attempts leaves you with only the tray icon |
| 1.1.3-F (N2, B12 unreachable) | While Rusty Muse is hidden and destroy is on, end the `msedgewebview2.exe` **browser process** (the one using the most memory; a renderer child only produces the crash dialog) in Task Manager, then wait | No window pops up on its own. Summoning afterwards brings back the last muse.ai page it had finished loading, not the home page. If the crash lands before the first page finishes loading, the rebuild starts at the home page; that is the documented fallback |
| 1.1.3-G (N3) | Hide the window, end `msedgewebview2.exe`, then press `Ctrl+Alt+M` once | Exactly one window appears, not a flash of a window plus another |
| 1.1.3-H (N6) | Minimize, quit from the tray, start Rusty Muse again | The size and position are the ones from before the minimize; repeat once with a maximized window, which comes back maximized |
| 1.1.3-I (N8) | **Enable destroy** on and a 1 minute threshold. Start a large download, hide the window and wait 3 minutes. Then use **Destroy now**, summon the window, hide it again and wait past the threshold | While the download runs, the log has `threshold reached, but a download is still running` once, not every 15 seconds, and no destroy. **Destroy now** is not held by the download: it destroys at once and the unfinished download is lost. After the summon, the next hidden period destroys on time with no hold line, because the download counter went with the old window |
| 1.1.3-J (B20) | Window on a secondary monitor at a different display scale, quit, start | It returns to that monitor, not the primary one |
| 1.1.3-K (N4) | Flip **Start with Windows** in the tray, quit, start Rusty Muse and read the log | The log prints a `start with windows` line only when the tick state and the registry disagreed, and the checkmark never flips on its own |
| 1.1.3-L (DN3, destroy off) | With **Enable destroy** off, hide the window and wait past the threshold, then summon it | The page is still there, unsuspended, and no destroy line is in the log |
| 1.1.3-N (weight) | With **Enable destroy** ticked, re-measure visible, suspended and destroyed, as in the bar | Within the bar limits. Write your figures in the table |

## Owner machine tests for 1.1.4

| Check | How | Expected |
| --- | --- | --- |
| 1.1.4-A (N2) | Open a specific chat from the chat list (a move inside the page, no full reload, is fine since 1.1.5), hide the window, end the `msedgewebview2.exe` browser process, then summon | The window comes back on that chat, not the home page, and never takes focus while still hidden. If the crash lands before the first page finishes loading, the rebuild starts on the home page; that is the documented fallback |
| 1.1.4-B (M3) | Minimize the window, end the browser process, wait | The rebuilt window stays minimized and never jumps to the foreground |
| 1.1.4-C (M4) | While hidden, end the browser process before the page has finished loading, then summon | The rebuilt window is suspended on the first load; the log shows the suspend for a page that had not finished loading |
| 1.1.4-D (B10 remainder) | Start a draft in a chat, then click a plain `facebook.com` or `instagram.com` link in the chat body (no new window) | The default browser opens it, the chat and the draft stay, and the log names the host |
| 1.1.4-E (M8) | In the page's DevTools console, run `window.open('https://github.com/')` programmatically | The log line reads `new window requested origin=https://github.com user_initiated=false`. 1.1.4 only records the flag; whether to ignore gesture-less opens is decided from this test before any behaviour change |
| 1.1.4-F (B20, mixed scales) | With the 1.1.3-J setup, move the window between monitors of different scales, quit, start | The window returns to its last position on the right monitor at every scale; nothing recentres |

## Owner machine tests for 1.2.0-beta.23

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.23-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.22`) and record pass or fail only after running them. Earlier
open beta rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.23-A (Config downgrade prunes orphan secret file) | Create a side-chat token at `trusted_chat`, quit, edit `config.json` to set `computer_use.level` to `"off"`, relaunch, and inspect the config folder | `trusted-chat-<id>.secret` is removed from disk; `bridge-token.secret` stays intact; old side-chat token returns HTTP `401` | not run |
| beta.23-B (Crash rebuild and rapid destroy-summon) | With **Enable destroy** on, trigger WebView2 crash rebuild and also press `Ctrl+Alt+M` during destroy close; repeat **Destroy now** quickly | No stuck hidden/missing window; **Destroy now** ignores duplicate triggers while closing; window returns cleanly | not run |
| beta.23-C (Update popup light-mode error contrast) | Inspect `ui/update.html` error state in Windows Light mode (or check CSS token) | Error message renders in high-contrast `#a52218` on `#fffdf9` (6.26:1), matching `reconnect.html` | not run |
| beta.23-D (OneDrive folder chunked write) | Optional if using OneDrive: grant a hydrated OneDrive folder with `read_write_ask` and run a chunked offset `fs_write_file` | Chunked write succeeds on a hydrated cloud-placeholder file while symlinks/junctions remain refused | not run |

## Owner machine tests for 1.2.0-beta.22

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.22-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.21`) and record pass or fail only after running them. Earlier
open beta rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.22-A (Corrupt tunnel secret fails closed) | With a saved cloud or own hostname, replace `tunnel-token.secret` with invalid bytes and turn on the connection | Connection fails closed with a clear message asking to reconnect; never falls back to a public quick link | not run |
| beta.22-B (Trusted chat token migration out of `config.json`) | Create a side-chat token at `trusted_chat` (or upgrade a config with a plaintext `token`), restart, and inspect `config.json` | `token` is empty/stripped in `config.json`; `trusted-chat-<id>.secret` holds the DPAPI-encrypted secret; token still works until revoked or level changes | not run |
| beta.22-C (Options Choice 3 Clear and locked `mcp_port`) | With Choice 1 Cloud active, inspect `#stable-clear` and `#mcp-port`; try changing `#mcp-port` | Both controls are disabled with clear explanations; active cloud connection and port stay untouched | not run |
| beta.22-D (Invalid/empty numeric field snap-back) | In **Rusty Options**, enter `999` for Local port and blur; clear Hidden threshold to empty and blur; wait for refresh | Error status shows for `999` and both fields snap back to their live saved values (`38451` and `30`) | not run |
| beta.22-E (Bauhaus dark/light theme, keyboard focus, plain words) | Inspect **Rusty Options**, reconnect popup, and update popup in both Windows Dark and Light modes using Tab/Shift+Tab | Warm charcoal/copper dark and paper/copper light themes render crisply, visible focus rings on every control, zero `"Mira"` text, zero rotating warning while Off | not run |
| beta.22-F (Elevated PowerShell no console flash & single-instance focus raise) | Trigger an approved elevated command on Windows; minimize or cover Rusty Muse with a maximized window and launch the Start Menu shortcut | No black PowerShell flash before UAC; launching the shortcut raises Rusty Muse above the maximized window | not run |

## Owner machine tests for 1.2.0-beta.20

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.20-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.19`) and record pass or fail only after running them. Earlier
open beta rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.20-A (Update beta.19 to beta.20 with stable endpoint active) | Update from `1.2.0-beta.19` to `1.2.0-beta.20` with Samer's existing stable endpoint active | Connection auto-starts to **Ready** on the same hostname and tokens, with no reconnect popup and no access code prompt in **Rusty Options** | not run |
| beta.20-B (Options hostname field blur fix) | Open **Rusty Options**, paste a hostname into **Use my own connection** -> **Public hostname**, then click into the **Tunnel token** field and wait a few seconds | Value stays completely intact (no leading character dropped, no blink clobber across background refreshes) | not run |
| beta.20-C (Fresh profile Connect once with the cloud) | On a fresh profile or cleared config (with File access or Computer use enabled), choose **Connect once with the cloud**, enter the access code, click **Connect once**, connect in Muse once, then quit and relaunch Rusty Muse | Provisioning succeeds, connection reaches **Ready**, and after quit + relaunch Rusty Muse returns to **Ready** automatically with no reconnect popup and no link paste | not run |
| beta.20-D (Private quick connection reconnect popup) | Choose **Private quick connection**, wait for **Ready**, then quit and relaunch Rusty Muse | The quick-connection reconnect popup opens with the link-only copy button and carries the clear **Connect once with the cloud** callout | not run |
| beta.20-E (Disabled connection stays disabled) | Turn off the connection in **Rusty Options**, update or quit and relaunch, and check `Get-Process cloudflared` in PowerShell | Connection stays **Off** after update and restart, with zero `cloudflared` processes and zero automatic cloud provisioning | not run |

## Owner machine tests for 1.2.0-beta.19

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.19-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.18`) and record pass or fail only after running them. Earlier
open beta rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.19-A (Update to beta.19: quick tunnel Ready, copy URL, paste to Mira, token unchanged) | With quick tunnel enabled and persistent bearer token already configured on `1.2.0-beta.18`, accept the signed update to `1.2.0-beta.19`; wait for Ready, click **Copy URL** in the URL handoff popup, inspect clipboard, and paste only that link to Mira | Popup shows only the new Connector URL (no bearer token field or copy) and `Paste this link to Mira. Token unchanged, do not paste token.`; clipboard holds only `https://<slug>.trycloudflare.com/mcp` (no token); Mira reconnects with the unchanged persistent bearer token; optional auto-copy toggle is off by default | not run |
| beta.19-B (Quit and relaunch: same URL-only handoff, token unchanged) | Quit Rusty Muse from the tray and relaunch; wait for quick tunnel **Ready**, copy URL from the handoff popup (or via tray **Open tunnel link** / notification if hidden), and paste only the link to Mira | Same URL-only handoff with one-click **Copy URL**, clipboard contains URL only (no token), persistent bearer token stays unchanged, and Mira bridge calls succeed | not run |
| beta.19-C (Tray-resident hide and show: URL unchanged, no paste needed) | Close the main window to the tray (`X`), wait a moment, then summon Rusty Muse back via tray left-click or `Ctrl+Alt+M` and test a bridge call | Quick-tunnel URL and bearer token stay unchanged, no reconnect popup opens, no notification fires, clipboard is untouched, and no paste to Mira is needed | not run |
| beta.19-D (Disable tunnel and relaunch: stays disabled) | Click **Stop tunnel** in **Rusty Options**, quit Rusty Muse, relaunch, and check `Get-Process cloudflared` in PowerShell | Tunnel stays **Disabled** (`tunnel_enabled: false`), zero `cloudflared` process runs, tray **Open tunnel link** is disabled, no notification fires, and clipboard is untouched | not run |
| beta.19-E (Rotate token: old rejected, new works; stable endpoint skips handoff) | Click **Rotate token** in **Rusty Options** and confirm; verify old bearer token is rejected (`401`) and new token works after one connector update; optionally verify **Auto-copy new quick-tunnel URL on Ready** copies URL only (never token) and that a configured stable named endpoint skips popup, auto-copy and notification | Old token rejected (`401`), new token accepted; Kill Switch still stops bridge/tunnel and rotates bearer; stable named endpoint triggers zero handoff popup, zero auto-copy and zero notification spam | not run |

## Owner machine tests for 1.2.0-beta.18

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.18-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.17`) and record pass or fail only after running them. Earlier
open beta rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.18-A (Update with stable endpoint: auto Ready, no reconnect popup) | Configure a Cloudflare named tunnel in **Rusty Options** (**Stable endpoint**: hostname + tunnel token), verify tunnel is **Ready** and connected in muse.ai, then apply an in-app update (or restart with a pending update marker on `1.2.0-beta.18`) | On first start of the updated version, the MCP bridge and named tunnel reach **Ready** automatically with the same `https://<hostname>/mcp` URL and same bearer token, and the **Tunnel reconnect needed** popup does NOT open (quick-tunnel mode still opens the popup with the new URL while keeping the bearer token unchanged) | not run |
| beta.18-B (Quit and relaunch: same URL, same token, bridge answers) | With stable endpoint active and muse.ai connector configured, quit Rusty Muse from the tray, relaunch, wait for **Ready**, and call a bridge tool from muse.ai without editing the connector | Same Connector URL (`https://<hostname>/mcp`) and same persistent bearer token (`bridge-token.secret` DPAPI-encrypted on disk); muse.ai bridge call (`initialize`, `tools/list`, `fs_read_file`) succeeds immediately | not run |
| beta.18-C (Disable tunnel stays disabled, zero `cloudflared`) | Click **Stop tunnel** in **Rusty Options**, quit Rusty Muse, relaunch, and run `Get-Process cloudflared` in PowerShell | **Rusty Options** shows **Disabled** (`tunnel_enabled: false`), zero `cloudflared` process runs, and no tunnel starts on launch | not run |
| beta.18-D (Rotate token: old rejected, new works after one connector update) | Click **Rotate token** in **Rusty Options** and confirm; test the existing muse.ai connector (expect rejection), then paste only the new **Bridge bearer token** into the same muse.ai connector (leaving the Connector URL unchanged) and test again | Old bearer token is rejected (`401 Unauthorized`); pasting the new bearer token once restores bridge calls on the same Connector URL; audit log records `rotate_token` without printing the token | not run |
| beta.18-E (Kill switch stops bridge and tunnel and revokes bearer) | Trigger and confirm the **Kill Switch** (`Ctrl+Alt+Shift+K`, tray, or Options); check `Get-Process cloudflared`, re-enable the bridge and tunnel, and test the previous bearer token before updating muse.ai | Kill Switch stops the MCP bridge and `cloudflared`, rotates/revokes the persisted bearer token (previous token fails with `401` after re-enable until the new token is pasted), keeps the saved `tunnel_hostname` and `tunnel-token.secret` intact, and starts the 30-minute Trusted chat cooldown | not run |

## Owner machine tests for 1.2.0-beta.17

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.17-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.16`) and record pass or fail only after running them. Earlier
open beta rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.17-A (Enabled tunnel survives update and auto-restarts) | With MCP bridge + built-in tunnel enabled on `1.2.0-beta.16`, accept the signed update to `1.2.0-beta.17`; watch startup without clicking Enable tunnel | Rusty Muse starts `1.2.0-beta.17`, restarts the built-in tunnel automatically with a fresh rotated Connector URL and bearer token, shows the **Tunnel reconnect needed** popup once with live progress and copyable new values, and closing the popup keeps the tunnel running (`tunnel_enabled: true` in `config.json`) | not run |
| beta.17-B (Enabled tunnel survives normal quit/relaunch and rotated values work) | Quit Rusty Muse from the tray while the tunnel is enabled, relaunch, open **Rusty Options**, copy the rotated Connector URL and bearer token into muse.ai | Tunnel restarts automatically on launch without clicking Enable tunnel, URL and token are new, and muse.ai connects cleanly | not run |
| beta.17-C (Disabled tunnel stays disabled across restart and Options edits) | Click **Stop tunnel** in **Rusty Options**, quit and relaunch Rusty Muse; also verify unrelated Options changes (zoom, icon animation) do not restart a stopped or errored tunnel | Tunnel stays `Disabled` after relaunch (`tunnel_enabled: false`, zero `cloudflared` process) | not run |

## Owner machine tests for 1.2.0-beta.16

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.16-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.15`) and record pass or fail only after running them. Open
beta.15, beta.14, beta.13, beta.12, beta.11, beta.10, beta.9, beta.8, beta.7,
beta.6, beta.5 and beta.4 rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.16-A (Transparent RM icon on dark and light taskbars) | Upgrade over `1.2.0-beta.15`; inspect installer `.exe`, uninstaller, Start Menu, Desktop shortcut, taskbar button, system tray icon and **Rusty Options** window on both Windows Dark mode (`#1C1C1C` taskbar) and Light mode (`#F3F3F3` taskbar) | Zero black background box anywhere; only the RM line work and two dot eyes show on transparent alpha; copper gradient reads crisply at both 16px and 32px on both dark and light taskbars | not run |
| beta.16-B (2200 ms morph smoothness and hover rest) | Launch Rusty Muse unpinned, time the startup Design 1 to Design 2 morph on taskbar and tray together, hover tray at ~15 seconds (rest), then wait past 60 seconds and hover tray again | Morph runs smoothly over ~2.2 seconds (`2200 ms`, ease in-out) on both tray and taskbar together with anchored eyes; hover inside 60s rest does nothing; hover after 60s replays smoothly | not run |
| beta.16-C (Hourly morph, Options toggle, reduced motion and identity) | Toggle **Animate tray and taskbar icon** off and back on in **Rusty Options**, test Windows **Animation effects** off, leave running 1 hour for hourly morph (checking 60s rest reset), and confirm **Rusty Muse** display name and `com.samer.musewrapper` profile continuity | Toggle off and OS reduced motion hold static transparent Design 2 immediately; hourly replay triggers once per hour and resets hover rest; all user-visible labels remain **Rusty Muse** and sign-in/config survive intact | not run |

## Owner machine tests for 1.2.0-beta.15

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.15-Windows-x64-setup.exe` (or via signed auto-update
from `1.2.0-beta.14`) and record pass or fail only after running them. Open
beta.14, beta.13, beta.12, beta.11, beta.10, beta.9, beta.8, beta.7, beta.6,
beta.5 and beta.4 rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.15-A (Rusty Muse display name and legacy migration) | Upgrade over `1.2.0-beta.14` (auto-update or setup `.exe`); inspect window title, taskbar button label/tooltip/Jump List, tray tooltip, Start Menu, Desktop shortcut (if present), Windows Installed Apps list, `%LOCALAPPDATA%\Muse` and `%LOCALAPPDATA%\com.samer.musewrapper` | Every user-visible surface says **Rusty Muse** (never bare `Muse`), only one Installed Apps entry (`Rusty Muse`) exists, old `Muse.lnk` targeting `muse-wrapper.exe` is replaced by `Rusty Muse.lnk`, unrelated shortcuts (such as Thorium/official Muse) are untouched, and sign-in/config in `com.samer.musewrapper` survive | not run |
| beta.15-B (Taskbar Design 2 icon and live morph) | Launch Rusty Muse unpinned, watch taskbar button and tray icon together at startup, wait 60 seconds, then hover the tray icon | Taskbar button shows Design 2 static at rest (never old Concept C, without restarting Explorer) and morphs Design 1 to Design 2 in sync with the tray icon on startup and tray hover | not run |
| beta.15-C (Secondary windows and autostart) | Open **Rusty Options** and toggle **Start with Windows** on then off; check taskbar icon on Rusty Options and `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | Rusty Options shows Design 2 on the taskbar and titlebar; autostart writes and removes `Rusty Muse` with no stale `Muse` entry left behind | not run |

## Owner machine tests for 1.2.0-beta.14

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.14-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.13, beta.12, beta.11, beta.10, beta.9, beta.8,
beta.7, beta.6, beta.5 and beta.4 rows stay part of the gate and remain
**not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.14-A (Startup morph and readability) | Launch Rusty Muse and watch both the system tray icon (16px/32px) and taskbar/window icon (32px/48px) | Both start on Design 1 (R stem on left), morph once into Design 2 over ~1s with anchored dot eyes, then hold static Design 2 crisply at both 16px and 32px | not run |
| beta.14-B (Tray hover replay and 60s rest) | Hover the tray icon 15 seconds after startup, then wait past 60 seconds and hover again | Hover inside the 60-second rest does nothing; hover after 60 seconds replays Design 1 to Design 2 on both tray and taskbar icons together | not run |
| beta.14-C (Hourly morph, Options toggle and reduced motion) | Leave running 1 hour (check hourly replay resets 60s hover rest); toggle **Animate tray and taskbar icon** off in **Rusty Options** and restart; also test with Windows **Animation effects** turned off | Toggle off stops animation immediately and persists Design 2 across restart; Windows reduced motion pauses animation and displays the notice in Options | not run |
| beta.14-D (Destroyed to tray, Quit and static icons) | Tick **Enable destroy**, use **Destroy now**, hover tray after 60s, summon window, then Quit; inspect setup `.exe`, `uninstall.exe`, Start Menu and desktop shortcut | Tray still animates while window is destroyed with zero errors; summon restores Design 2; Quit exits cleanly; all installer and shortcut icons show static Design 2 | not run |

## Owner machine tests for 1.2.0-beta.13

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.13-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.12, beta.11, beta.10, beta.9, beta.8, beta.7,
beta.6, beta.5 and beta.4 rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.13-A (A12-01 NSIS installer and uninstaller icons) | Inspect `Rusty-Muse-1.2.0-beta.13-Windows-x64-setup.exe` in File Explorer (details 16px and medium/large icon views), run the install wizard, and check `uninstall.exe` in `%LOCALAPPDATA%\Muse\` | Both the setup `.exe` and `uninstall.exe` (and installer wizard titlebar) show the new black-background rusty orange-red `R` with Muse character face, not the generic NSIS icon | not run |

## Owner machine tests for 1.2.0-beta.12

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.12-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.11, beta.10, beta.9, beta.8, beta.7, beta.6,
beta.5 and beta.4 rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.12-A (A11-01 trailing separator & ancestor junction swap) | Grant `C:\Temp\parent\work`, edit `config.json` to add a trailing `\` on a junction grant root and test `fs_read_file`; then replace `C:\Temp\parent` with an NTFS junction (`mklink /J`) to another folder containing `work` and test `fs_read_file` | Both the trailing-separator junction root and the ancestor-junctioned grant fail closed at config load and at runtime | not run |
| beta.12-B (A11-02 atomic approval burst serialization) | With `file_approval_default: ask` and computer use at `ask_every_action`, fire simultaneous `fs_write_file` and `computer_run_command` requests (and test while the Kill Switch confirmation is open) | Exactly one native approval dialog opens; simultaneous requests fail immediately with the busy audit reason and never stack dialogs | not run |
| beta.12-C (New Rusty Muse icon set on Windows) | Inspect the NSIS installer exe icon, installed Start Menu shortcut, taskbar icon, app window titlebar (16px at 100% DPI), and system tray icon | All surfaces show the new black-background rusty orange-red `R` with Muse character face, crisp at 16px with transparent corners and no white halo | not run |

## Owner machine tests for 1.2.0-beta.11

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.11-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.10, beta.9, beta.8, beta.7, beta.6, beta.5 and
beta.4 rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.11-A (A10-01 grant-root symlink/junction swap & config denylist) | Grant a test folder, delete it, replace it with an NTFS junction (`mklink /J`) to `%USERPROFILE%\.ssh` or `%LOCALAPPDATA%\com.samer.musewrapper`, and call `fs_list_dir` / `fs_read_file`; also add `C:\Windows` directly into `config.json` `allowed_folders` and restart | Junction-replaced grant is refused at runtime even with `follow_symlinks: true`; `C:\Windows` is stripped at config load and refused at runtime | not run |
| beta.11-B (A10-02 Windows drive-relative commands) | Add `powershell.exe` to `denied_apps` and try `C:powershell.exe`; try `C:runas.exe` with `elevated_policy: always_refuse`; try elevated `C:whoami` with `a&b` and `whoami.bat` in `cwd` | All three are refused and audited before launch | not run |
| beta.11-C (A10-03 live elevated foreground & file-cap re-check) | Open an elevated Command Prompt, trigger a mouse click approval under `elevated_policy: ask`, switch **Elevated policy** to `Always refuse` in Rusty Options, then click Approve; repeat with a file write approval while lowering `max_file_mb` or disabling chunked transfer | Both abort after Approve with live-policy denial and are audited | not run |
| beta.11-D (A10-05 kill switch during UAC prompt) | Request an elevated `computer_run_command` so Windows UAC opens; trigger and confirm Kill Switch while UAC is on screen, then click Yes on UAC | Post-kill abort runs `kill_ai_processes()`, writes a `denied` audit entry naming the surviving elevated PID, and raises a desktop toast warning | not run |
| beta.11-E (A10-06 / A10-07 tunnel error retry & modal write serialization) | With tunnel **Ready**, end `cloudflared` in Task Manager and check **Rusty Options**; with `file_approval_default: ask`, open a write approval dialog and send a second `fs_write_file` | Tunnel shows **Error** with **Enable tunnel** button that restarts in one click; second `fs_write_file` is refused immediately while the first dialog is open | not run |

## Owner machine tests for 1.2.0-beta.10

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.10-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.9, beta.8, beta.7, beta.6, beta.5 and beta.4
rows stay part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.10-A (F-02 trailing dot / dot-in-stem / relative cwd) | Add `powershell` to `denied_apps` and try `powershell.exe.`; test elevated `deploy.v2` with `deploy.v2.bat` in cwd and `a&b` arg | Both refused before launch | not run |
| beta.10-B (F-03 live policy re-check during approval) | Trigger a file write or `computer_run_command` approval dialog, lower level / revoke folder / add command to `denied_apps` in Rusty Options, then click Approve | Action aborts with live-policy denial and is audited | not run |
| beta.10-C (F-08 own-UI guard during open & dialogs) | While opening Rusty Options or showing a native folder picker / update dialog, request `computer_screenshot` | Screenshot is refused immediately | not run |
| beta.10-D (F-09 support zip & redaction) | Click **Save log for support** after a file-bridge action and check the zip entries | Zip contains redacted `muse*.log` only, never `audit.log` or `audit.1.log` | not run |
| beta.10-E (F-11 / F-12 updater & kill switch dialog) | Minimize an automatic update popup and click **Check for updates**; press Kill Switch twice to bypass, then re-enable and press once | Manual check focuses existing update popup; repeat/stale kill dialog does not trigger unconfirmed bypass | not run |

## Owner machine tests for 1.2.0-beta.9

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.9-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.8, beta.7, beta.6, beta.5 and beta.4 rows stay
part of the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.9-A (`computer_run_command` with Rusty Muse foreground) | Keep the Rusty Muse chat window focused. Ask the AI for a non-elevated `computer_run_command` at `trusted_chat` and again at `ask_every_action`, and for a click and screenshot | `computer_run_command` runs at `trusted_chat` and prompts at `ask_every_action` while Rusty Muse is in front; click on Rusty Muse is still refused and audited; screenshot stays refused while Options/dialog is open | not run |
| beta.9-B (Q-01 surviving descendant retried) | Trigger the kill switch with a tracked tree that leaves a descendant alive, then press the kill switch again | First press counts and names the surviving descendant PID; second press retries it and clears it once gone | not run |
| beta.9-C (Q-02 kill switch during reconnect popup) | While the reconnect popup is open, trigger and confirm the kill switch, then close the popup | Tunnel stops before config saves, `tunnel_enabled` stays off, and no `cloudflared` runs on restart | not run |
| beta.9-D (Q-03 Windows `PATHEXT` resolution) | Put `mytool.exe` on `PATH` (no `.bat`/`.cmd` shadowing it) and `run.bat` in a test dir; run elevated `mytool` with `(x)` and elevated `run` with `a&calc` | `mytool` is allowed to reach approval (native `.exe`); `run` is refused before UAC | not run |

## Owner machine tests for 1.2.0-beta.8

All rows below are **not run**. Run them on
`Rusty-Muse-1.2.0-beta.8-Windows-x64-setup.exe` and record pass or fail only
after running them. Open beta.7, beta.6, beta.5 and beta.4 rows stay part of
the gate and remain **not run**.

| Check | How | Expected | Status |
| --- | --- | --- | --- |
| beta.8-A (P-01 dropped tokens audited at load) | Create a side-chat token at `trusted_chat`, quit, lower the computer use level in `config.json`, start `1.2.0-beta.8` | **Rusty Options** lists no token and `audit.log` has a `drop_trusted_chats` entry with the token count | not run |
| beta.8-B (P-03, P-04 elevated extensionless and quote/paren batch refusal) | Put `run.bat` on `PATH`. Ask the AI to run `run` elevated with `a&calc`, then `run.bat` elevated with `hello"world` and `(echo)` | Each is refused before UAC and audited; `calc` does not start | not run |
| beta.8-C (P-02, P-06b surviving PIDs named) | Trigger the kill switch with a process that cannot be stopped (for example an elevated process or another user's process) | Toast and `audit.log` count and name the surviving PID(s) | not run |
| beta.8-D (P-06a live denylist edit during approval) | At `ask_every_action`, request a click in Notepad. While the approval dialog is open, add `notepad.exe` to `denied_apps` in **Rusty Options**, then click **Allow** | The click is refused as on the denylist and audited | not run |
| beta.8-E (P-05 tunnel disable race) | During the reconnect popup, open **Rusty Options**, click **Disable tunnel**, then close the popup | `tunnel_enabled` stays off and no `cloudflared` runs on restart | not run |

## Owner machine tests for 1.2.0-beta.7

These cover the beta.7 fixes a unit test cannot prove. Run them on
`Rusty-Muse-1.2.0-beta.7-Windows-x64-setup.exe` and write pass or fail next to
the check. Results are recorded only after the owner runs them. The beta.6
rows below that are still open stay part of the gate.

| Check | How | Expected |
| --- | --- | --- |
| beta.7-A (update from beta.6 with tunnel running) | On `1.2.0-beta.6`, enable a bridge and **Enable tunnel** until **Ready**, then accept the update to `1.2.0-beta.7` with **Install now**. While the installer runs, and again after the new version has started, run `Get-Process cloudflared` in PowerShell. This is the first update that runs the beta.6 updater path end to end | Before the installer starts, the tunnel and MCP server stop. While the installer runs and after the new version starts, `Get-Process cloudflared` finds nothing. The **Tunnel reconnect needed** popup appears once on the first start and says the Connector URL and bearer token have changed |
| beta.7-B (foreground changes to a denylisted app after the approval) | Add an app to the denylist in **Rusty Options**. Computer use at `ask_every_action`. Ask the AI for one click in Notepad. When the approval dialog appears, bring the denylisted app to the front, then press **Allow** | The click is refused with "foreground app changed" or a denylist message, the audit log has a denied line, and nothing is clicked in the denylisted app |
| beta.7-C (elevated batch file with a cmd metacharacter) | Create `run.bat`. Ask the AI to run it elevated with the single argument `a&calc` | The command is refused because the argument contains a cmd metacharacter, `calc` does not start, and the audit log has a refused line |
| beta.7-D (kill switch with child processes) | Ask the AI to run `cmd /c "ping -n 30 127.0.0.1"` several times so that a handful of child processes exist, then trigger the kill switch and confirm. Repeat with one process that cannot be stopped, for example one running as another user | Only processes created by Rusty Muse's processes after their parent are ended (the Windows snapshot path, no `taskkill /T`), and unrelated processes keep running. On `1.2.0-beta.8` or newer, a surviving process is counted and named by PID in the notification and the audit line (`beta.7` logged counts only). Status: not run |
| beta.7-E (interrupted first download) | Quit Rusty Muse, delete the `tunnel/` folder in the app data folder, start it and press **Enable tunnel**. While the first `cloudflared` download runs, end Rusty Muse in Task Manager, then start it again | The stale `.part` file is removed from the `tunnel/` folder at the next start, and the next download completes and the tunnel reaches **Ready** |
| beta.7-F (Options during the reconnect popup) | Repeat beta.7-A up to the popup. While it is open, open **Rusty Options**, press **Enable tunnel**, then press **Later**. Repeat the round, and in **Rusty Options** press **Disable tunnel** before closing the popup | After Enable then **Later** the tunnel setting stays on and the tunnel keeps running. After Disable then closing the popup the tunnel setting is off and no `cloudflared` runs |
| beta.7-G (side-chat tokens dropped at upgrade) | Create a side-chat token at `trusted_chat`, quit, lower the computer use level in the config file, then start Rusty Muse | **Rusty Options** lists no side-chat token and the audit log has a `drop_trusted_chats` line (broken in `1.2.0-beta.7`, fixed in `1.2.0-beta.8` P-01; test on `beta.8`). Status: not run |
| beta.7-H (approved click lands in the approved app) | Computer use at `ask_every_action`. Ask the AI for one click in Notepad, press **Allow** without touching anything else | The click lands in Notepad and the audit log has an `allowed` line. If it is refused with "the foreground app changed after the approval" or "input aimed at Rusty Muse itself", record the exact audit line |

## Owner machine tests for 1.2.0-beta.6

These cover the beta.6 fixes a unit test cannot prove. Run them on
`Rusty-Muse-1.2.0-beta.6-Windows-x64-setup.exe` and write pass or fail next to
the check. An update from `1.2.0-beta.5` is the first update that runs the
installed beta.5 updater, so beta.6-A and beta.6-B are the first real test of
the stop, marker and reconnect popup path. The beta.5 and beta.4 rows below
that are still open stay part of the gate.

| Check | How | Expected |
| --- | --- | --- |
| beta.6-A (update from beta.5 with tunnel running) | On `1.2.0-beta.5`, enable a bridge and **Enable tunnel** until **Ready**, then accept the update to `1.2.0-beta.6` with **Install now**. While the installer runs, and again after the new version has started, run `Get-Process cloudflared` in PowerShell | Before the installer starts, the tunnel and MCP server stop. While the installer runs and after the new version starts, `Get-Process cloudflared` finds nothing. The **Tunnel reconnect needed** popup appears once on the first start and says the Connector URL and bearer token have changed |
| beta.6-B (reconnect popup answers) | After beta.6-A, press **Start tunnel now**. Repeat beta.6-A and press **Later**. Repeat once more, and while the popup is open use the tray to open **Rusty Options**, press **Enable tunnel**, then press **Later** in the popup. After each round, quit and start again | **Start tunnel now** shows progress, then a new Connector URL and a masked token with **Show** and **Copy**, and `Get-Process cloudflared` finds exactly one process. **Later** leaves the tunnel off and the tunnel switch in **Rusty Options** off. Enabling the tunnel from Options and then pressing **Later** keeps the tunnel running and the switch on. No round shows the popup at the next start; the tunnel starts again at the next start only when it was left on |
| beta.6-C (app ends while the popup is open) | Repeat beta.6-A. While the reconnect popup is open, end the Rusty Muse process in Task Manager, then start Rusty Muse again | No popup appears and the tunnel does not start: `Get-Process cloudflared` finds nothing and the tunnel switch in **Rusty Options** is off |
| beta.6-D (focus change after an approval) | Computer use at `ask_every_action`. Ask the AI for one click in Notepad. When the approval dialog appears, open **Rusty Options** from the tray so it is in front, then press **Allow** | The click is refused because a Rusty Muse window is in front, and the audit log has a denied line saying input aimed at Rusty Muse itself is refused. Nothing is clicked in Rusty Options |
| beta.6-E (side-chat token outside Trusted chat) | Set computer use to `ask_every_action`, then try to create a side-chat token in **Rusty Options** | Creation is refused with "Switch Computer use to Trusted chat before creating a side-chat token." and no token is listed |
| beta.6-F (approval timeout audit) | Computer use at `ask_every_action`, ask for one mouse click and leave the approval dialog alone for two minutes | After 120 seconds the dialog closes by itself, the action is denied, and the audit line says `approval timed out after 120 s` |
| beta.6-G (kill switch twice with an elevated AI process) | Ask the AI to run one elevated command that keeps running, confirming the UAC prompt. Trigger the kill switch and confirm, then trigger it again and confirm | If the elevated process survives, both notifications say how many elevated processes may still be running, and both audit lines say the same. Once you close it yourself, the next press no longer reports it |

## Owner machine tests for 1.2.0-beta.5

These cover the beta.5 fixes a unit test cannot prove. Run them on
`Rusty-Muse-1.2.0-beta.5-Windows-x64-setup.exe` and write pass or fail next to
the check. The beta.4 rows below that are still open stay part of the gate.

| Check | How | Expected |
| --- | --- | --- |
| beta.5-A (update from beta.4 with tunnel running) | On `1.2.0-beta.4`, enable a bridge and **Enable tunnel** until **Ready**, then accept the update to `1.2.0-beta.5` with **Install now**. While the installer runs, and again after the new version has started, run `Get-Process cloudflared` in PowerShell | An update runs the installed beta.4 updater, which does not stop the tunnel and writes no reconnect marker. While the installer runs, the beta.4 `cloudflared` may still be listed. At the first beta.5 start, `cleanup_stale` ends any `cloudflared` running from Rusty Muse's own `tunnel/` folder, and the log says how many it ended. After the start `Get-Process cloudflared` finds at most the one new tunnel process |
| beta.5-B (no reconnect popup after beta.4) | After beta.5-A, look at the first start of the new version and open **Rusty Options** | No **Tunnel reconnect needed** popup appears, because beta.4 saved no marker. The tunnel was enabled, so it starts again by itself and **Rusty Options** shows a new Connector URL and a new masked token; paste the new pair into muse.ai. The stop, marker and popup path first runs on an update from beta.5, see beta.6-A and beta.6-B |
| beta.5-C (own-window refusal) | Computer use at `trusted_chat`, elevated policy `Ask`. Ask the AI for an elevated `computer_run_command`, and while the approval dialog is open have it click the **Allow** coordinates. Then open **Rusty Options** and ask for a click inside it and a `computer_screenshot` | The click on the approval dialog is refused and audited, the dialog stays open for you. The click inside Rusty Options is refused and audited. The screenshot is refused with an error saying a Rusty Muse settings, update or approval window is open. (From `1.2.0-beta.9`, `computer_run_command` itself is allowed while Rusty Muse is foreground; clicks, typing and screenshots remain refused.) |
| beta.5-D (masked tokens) | Open **Rusty Options** with the bridge on and one side-chat token. Press **Show** on the bearer token, wait 30 seconds; press **Show** again and click another window; press **Copy** on a masked token and paste it into Notepad | Tokens are masked by default. **Show** reveals the value, which masks again after 30 seconds or as soon as the window loses focus. **Copy** pastes the full token while the field stays masked |
| beta.5-E (approval timeout) | Computer use at `ask_every_action`, ask for one mouse click and leave the approval dialog alone for two minutes | After 120 seconds the dialog closes by itself, the action is denied, and the audit log has the denial |
| beta.5-F (kill switch with an elevated AI process) | Start Notepad yourself. Ask the AI to run one ordinary command (for example `ping -t 127.0.0.1`) and one elevated command, confirming the UAC prompt. Trigger the kill switch and confirm | The ordinary AI process tree ends. If the elevated one survives, the notification says how many elevated processes may still run, and the audit line says the same. Your own Notepad stays open |
| beta.5-G (side-chat token after lowering the level) | At `trusted_chat`, create a side-chat token and make one call with it (no prompt). Set the level to `ask_every_action` and repeat the call with the same token | The repeated call is rejected as unauthorized, because lowering the level revoked the token; it never runs without a prompt. **Rusty Options** shows no side-chat tokens any more, and the audit log has one line with the number revoked |
| beta.5-H (non-ASCII download name) | Download a file named `Zoë.pdf` from muse.ai (a chat attachment you uploaded with that name) | The file saves as `Zoë.pdf` in Downloads, Rusty Muse keeps running, and the draft in the chat is still there |

## Owner machine tests for 1.2.0-beta.4

| Check | How | Expected |
| --- | --- | --- |
| beta.4-A (Update popup & auto-update) | Update from `1.2.0-beta.3` to `1.2.0-beta.4` via automatic updater (or install over `beta.3`) | Redesigned popup (`560x540`) shows `21px` title, `15.5px` body, scroll-only notes, large buttons, dark/light themes, keyboard focus (`Escape` = Later); update succeeds with settings preserved |
| beta.4-B (Allowed-max bridge defaults) | Open **Rusty Options** and grant a test folder | Defaults show `Allow`, dotfiles and symlinks shown (secrets still blocked), chunked transfer on, 25 MB file cap, 5 MB chunk cap; chunked `fs_read_file` / `fs_write_file` return `total`, `next_offset`, `eof` and binary base64 works |
| beta.4-C (Trusted chat & elevated Ask) | Set Computer use to `trusted_chat`, expiry `forever`, add one test app to user denylist, confirm elevated policy is `Ask`, create a side-chat capability token | Allowed apps work without prompts; denied app is blocked; elevated command raises approval dialog; side-chat token works independently and can be revoked |
| beta.4-D (Tunnel 96s DNS & DoH) | Click **Enable tunnel** | Status shows **Waiting for DNS** with Connector URL copyable immediately; logs sanitized stderr + DNS/connect/TLS/HTTP cause if slow; DoH fallback runs if needed; after 96s DNS lag, tunnel stays alive as **Ready (local DNS warning)** |
| beta.4-E (Muse connector end-to-end) | Paste Connector URL (`/mcp`) and token into `muse.ai` custom connector (keep token secure) | `initialize`, `tools/list`, and `fs_read_file` succeed |
| beta.4-F (Kill switch confirm, bypass & cooldown) | Trigger kill switch (`Ctrl+Alt+Shift+K`, tray, or Options); cancel once; press twice quickly while open; verify after confirm | Cancel leaves everything running; confirm stops bridge, tunnel and trusted sessions, kills an AI-started test process, leaves user apps running, and enforces 30-minute trust cooldown; second press bypasses dialog immediately |

## Owner machine tests for 1.2.0-beta.3

| Check | How | Expected |
| --- | --- | --- |
| beta.3-A (Upgrade from beta.2) | Install `Rusty-Muse-1.2.0-beta.3-Windows-x64-setup.exe` over `1.2.0-beta.2` (or accept the beta auto-update) | Session, settings and zoom stay intact; **Enable destroy** remains off unless previously ticked |
| beta.3-B (Built-in tunnel) | Enable **File access** (`read_only`) with one test folder, then click **Enable tunnel** in **Rusty Options** | Downloads pinned `cloudflared 2026.12.2` (~53 MB) with progress, verifies SHA-256, runs live MCP `initialize` check, shows **Ready** with Connector URL (`/mcp`) and Bearer token copy buttons |
| beta.3-C (Muse connector end-to-end) | In `muse.ai` (**Settings, Connectors, Add custom connector**), paste Connector URL and Bearer token, save and test | `initialize` returns HTTP `200` with `Mcp-Session-Id` (no `RemoteDisconnected`), `tools/list` shows file tools, `fs_read_file` reads a test file inside the granted folder |
| beta.3-D (Kill switch & remove) | Press `Ctrl+Alt+Shift+K` (or click Kill Switch in Options/tray); test **Remove tunnel tool** if desired | Stops `cloudflared` and MCP listener immediately and resets levels to `off`; remove deletes the `tunnel/` folder |

## Owner machine tests for 1.2.0-beta.2

| Check | How | Expected |
| --- | --- | --- |
| beta.2-A (Rusty Options) | Right click the tray, click **Rusty Options** (above **Quit Rusty Muse**) | Opens isolated local settings window; toggling **Enable destroy**, zoom or download dialog stays in sync with the tray menu; closing destroys the window |
| beta.2-B (Update channel) | In **Rusty Options**, verify default channel is `beta`, switch to `stable` and back to `beta`, run **Check for updates** | Beta checks `beta-latest.json`; stable checks `latest.json`; no downgrade offered from `1.2.0-beta.2` to `1.1.6` |
| beta.2-C (Zero listeners by default) | With file access `off` and computer use `off`, run `netstat -ano` (or `Get-NetTCPConnection -LocalPort 38451`) | Nothing listening on port `38451` |
| beta.2-D (File access & default Deny) (superseded in beta.4/beta.5: dotfiles are shown and writes default to `Allow`, see beta.4-B) | Enable `read_write_ask`, pick a non-system test folder, confirm token appears in Options, issue an MCP `fs_read_file` and `fs_write_file` | Read succeeds inside granted folder; `..` traversal and dotfiles are denied; write raises native dialog with **Deny** as default button; audit log records action without file contents |
| beta.2-E (Computer use & kill switch) | Enable `observe_only` or `ask_every_action`, test `computer_screenshot` and an action, then press `Ctrl+Alt+Shift+K` (or tray/Options kill switch) | Screenshot returns PNG; elevated window is refused; input asks with default **Deny**; kill switch stops the MCP listener immediately and sets both levels back to `off` |
| beta.2-F (Main isolation) | Verify main `muse.ai` page has no access to Options commands | `window.__TAURI__` is not exposed; main capability remains `permissions: []` |

## Owner machine tests for 1.1.5

| Check | How | Expected |
| --- | --- | --- |
| 1.1.5-A (P1) | With **Enable destroy** ticked, open a side chat from the list, **Destroy now**, then summon | The window comes back on that side chat, not the main page |
| 1.1.5-B (P1, crash) | Open a side chat, hide, end the `msedgewebview2.exe` browser process, summon | Back on that side chat; no focus was taken while hidden. The draft is lost, as documented |
| 1.1.5-C (P7) | Hide Rusty Muse, end a renderer process, wait, then summon | No dialog appears while hidden; the reload question appears after the summon |
| 1.1.5-D (P4) | Minimize, end the browser process before the page loads, wait | The log shows the suspend retry for the minimized rebuild |
| 1.1.5-E (P10) | Use Rusty Muse for a while, open chats and a link, then read `muse.log` | No line contains a URL path, only scheme and host |

### Excluded by the owner (accepted limits, untested)

- Windows shutdown with Rusty Muse in the tray.
- The offline page on real network loss (section 12 below is kept for reference but is not part of the gate).
- The hotkey on an AltGr keyboard layout.

## Before you start

1. Install `Muse_1.1.6_x64-setup.exe` (stable) or `Rusty-Muse-1.2.0-beta.23-Windows-x64-setup.exe` (beta). If Windows shows the blue SmartScreen
   box, choose **More info**, then **Run anyway**. It appears because the
   installer is not code signed.
2. Turn notifications on: **Settings**, **System**, **Notifications**. Find
   **Rusty Muse** in the list and switch it on, then turn **Do not disturb** (Focus
   Assist) off. Without this a toast cannot appear, and that is a Windows
   setting, not a Rusty Muse fault. If Rusty Muse is not in the list at all, the Start menu
   shortcut is missing the app id the installer stamps on it: reinstall from the
   current installer and check the log line that names the shortcut. The
   download completion dialog does not depend on any of this.
3. Know the log: `%LOCALAPPDATA%\com.samer.musewrapper\logs\muse.log`. Paste
   `%LOCALAPPDATA%\com.samer.musewrapper\logs` into the address bar of File
   Explorer to open the folder. A test that fails is explained by the last lines
   of that file. Every notification attempt logs one line: `accepted by
   Windows`, or `failed` with the error and its code.

## The tests

### 1. First start and sign-in

Start Rusty Muse from the Start menu. The window opens on the muse.ai home page. Sign
in. The whole flow, including the Facebook account step, stays inside the
window and ends signed in.

### 2. Restart keeps the session

Close Rusty Muse from the tray (**Quit Rusty Muse**), start it again. You are still signed in
with no prompt.

### 3. Close to tray, one time notice

Click the window's X. The window disappears, Rusty Muse stays in the notification area,
and a toast tells you it is still running. Hide it a second time: no second
toast. Click the tray icon once: the window comes back.

### 4. External links

On a muse.ai page, click an ordinary external link (one that leaves muse.ai, for
example a GitHub link in a shared note). The default browser opens it, Rusty Muse does
not navigate away, and the log gains a line naming the host. Repeat with
Ctrl+click. Then click a plain `facebook.com`, `meta.com` or `instagram.com`
link inside a chat body: the browser opens it and the chat, the draft and any
attachment stay untouched.

### 5. Downloads

Download two files with the same name from the site. The first saves as
`name.ext` in your Downloads folder (`D:\Downloads` on the reference machine), the
second as `name (1).ext`. No file is called `download`. Each finished download
raises a small native dialog naming the file, with **Open folder** and
**Close**; **Open folder** opens the folder that holds it.
The dialog appears even when Rusty Muse is hidden in the tray, and turning **Download
complete dialog** off in the tray menu stops it. A toast also reports the start
and the result, the tray tooltip names the file while it downloads
(`Downloading name.ext`) and goes back to `Rusty Muse` a few seconds after it ends,
and the log has one line per download with the notification outcome, accepted
or the Windows error. With **Download complete dialog** on, the dialog is what
proves the download finished even if Windows drops the toast.

### 6. Screenshot to clipboard

Press `Ctrl+Alt+S`. A toast confirms or names the failure. Paste into Paint: the
screenshot is there.

### 7. Hotkeys and fallbacks

Press `Ctrl+Alt+M` while the window is hidden: it comes back. Look in the log for
the line that records which candidate was registered. If another program already
owns a combination, Rusty Muse logs the fallback it took and the hotkey still works.

### 8. Hide, suspend, destroy, summon

Tick **Enable destroy** in the tray first: this step destroys the page at the
threshold, and with the switch off (the default) nothing is destroyed. Hide the
window and leave the machine alone for 31 minutes (or set
`hidden_threshold_minutes` to 1, restart Rusty Muse, and wait 2 minutes, then set it
back to 30). Within a minute of hiding, weight drops to the suspended figures.
At the threshold the webview is destroyed: weight drops to the shell figure and
the log says the webview was destroyed. Press `Ctrl+Alt+M`: the window returns in
7 to 10 seconds, still signed in. With the switch off, the suspended figures hold
and no destroy line appears, whenever you wait.

### 9. Enable destroy, both modes

This replaces the retired **Keep ready** step. The tray menu now has one switch,
**Enable destroy**, and a **Destroy now** item that is greyed out while the
switch is off.

- New install: **Enable destroy** is off. Hide the window, wait past the
  threshold (step 8's shortcut), and confirm the log has no destruction line and
  weight stays at the hidden and suspended level. Type a draft in a chat, attach
  a file, hide the window, wait past the threshold, summon it: the draft text and
  the attachment are exactly as left, and the page did not reload.
- Tick **Enable destroy**. Then hide the window and wait again: at the threshold
  the webview is destroyed and weight falls to the shell figure.
- Tick **Enable destroy** while the window is already hidden and past the
  threshold: the destroy runs within 15 seconds, without a restart. The log says
  the switch turned it on and the destroy line follows.
- Untick it while the window is hidden and past the threshold: nothing more is
  destroyed, and a summon brings the same page back.
- Destroy the window (threshold or **Destroy now**), then untick and tick
  **Enable destroy**: the shell stays destroyed either way and a summon still
  rebuilds the window.
- **Destroy now** while the switch is off: the item cannot be clicked. With the
  switch on it destroys the window at once, and the log records the change.
- Upgrade from 1.1.1 or 1.1.2: **Enable destroy** comes up off either way,
  because 1.1.2's migration could read the retired `keep_ready` as a yes. Check
  `destroy_enabled` in the config file: it is `false` and
  `destroy_default_applied` is `true` after the first start on this version. If
  you want the 7.4 MB shell, tick **Enable destroy** yourself; that tick
  survives every later restart.
- Minimize the window with the switch on and off: in both modes the taskbar
  button stays, the page is suspended while minimized, and restoring it resumes
  the page without a reload.

### 9b. Windows notification settings

**Settings**, **System**, **Notifications**: **Rusty Muse** is on, and **Focus assist**
(now **Do not disturb**) is off. A toast from a finished download means the
Windows channel works. If no toast ever appears on a machine, the app is still
correct: the download dialog in step 5 is the completion proof and its
**Open folder** button must work. The log has one line per notification attempt,
either `accepted` or the Windows error code, which is what to read when a toast
does not appear.

### 10. Downloads folder and Start with Windows

Tray, **Open Downloads folder**: Explorer opens at your Downloads folder. Toggle
**Start with Windows** on, restart Windows, and Rusty Muse starts hidden in the tray
with no window. Turn it back off and confirm the Registry entry is gone (the log
records the change).

### 11. Window geometry

Move and resize the window, maximise it, quit, and start again: position, size
and maximised state come back. Then maximise, quit, and change the screen
resolution to something smaller, or unplug the second screen; Rusty Muse opens fully
on a visible screen instead of off the edge.

### 12. Offline page (untested, accepted limit since 1.1.5)

Disable the network adapter, quit and start Rusty Muse. You get the offline page with
a **Retry** button, not a blank window. Re-enable the network and press
**Retry**: muse.ai loads.

### 13. Config file

Open `%LOCALAPPDATA%\com.samer.musewrapper\config.json`. Change
`hidden_threshold_minutes` to `0`, restart, and use the app once (hide it or use
a tray toggle), then open the file again: Rusty Muse wrote `1` back. The clamped value
reaches disk on the next config write, not at startup, so opening the file
straight after a restart can still show `0`. Break the JSON on purpose (delete a
brace), restart: Rusty Muse starts with defaults, still signed in, and the log says the
file was not valid JSON.

### 14. Log rotation

With Rusty Muse running through a few long sessions, `muse.log` in the logs folder
never passes 1 MB. The folder holds at most `muse.log` plus `muse.1.log` to
`muse.4.log`, and the oldest is dropped.

### 15. GPU acceleration off

Quit Rusty Muse, set `"gpu_acceleration": false` in the config file, and start it. A
toast warns that this mode has its own profile and needs one sign-in; sign in
once. Graphics should feel the same or better on the HD 6450. Set it back to
`true` and your normal session is still signed in.

### 16. Single instance

With Rusty Muse running, start Rusty Muse again from the Start menu. No second window
appears; the existing one comes to the front, and the log says a second launch
was detected. Start it again from a shortcut with a long launch delay: same
result.

### 17. Uninstall keeps the profile

Uninstall from **Settings**, **Apps**, **Installed apps**. The uninstaller asks
whether to delete the application data; leave it unticked. Reinstall
the installer from Before you start and start it: still signed in, window position and
tray settings unchanged.

### 18. Automatic update prompt

With a newer release published, quit and start Rusty Muse and wait half a minute (the
first check waits 15 seconds). The update popup opens with the current and new
version, the channel, the release notes and the buttons **Install now**,
**Later** and **Open on GitHub**. (Stable `1.1.x` showed a native
dialog with **Update now**, **Later** and **View release notes**; on the
`1.2.0` betas that dialog is only the fallback when the popup window cannot be
created.)

- **Later** has the keyboard focus when the popup opens; pressing Escape
  answers Later.
- Press **Open on GitHub**: the browser opens the release page and Rusty Muse
  stays on the current version.
- Press **Later**: the popup closes, `dismissed_version` in the config file now
  holds the newer version, and restarting Rusty Muse does not prompt again on its own.
- Right click the tray and press **Check for updates**: the same popup appears
  even though the automatic prompt was dismissed.
- Press **Install now**: the bridge and tunnel stop, the signed installer
  downloads and runs in passive mode, and Rusty Muse restarts on the new
  version.

To test the failure path, disconnect the network and press **Check for updates**:
a native dialog says **Could not check for updates** with a plain reason and offers
**Retry** and **Close**. No toast is used for a manual check. Press **Retry** while
still offline: the dialog comes back. Press **Close**: Rusty Muse keeps working.

- If the answer takes more than a second, a **Checking for updates** progress
  dialog appears first and closes itself when the answer arrives.
- Leave Rusty Muse running offline for six hours: the automatic check stays quiet until
  that backoff has passed, then tries once more. The log holds one line per
  attempt, never a ten minute retry loop.

### 19. Crash log and support zip

Right click the tray and press **Save log for support**. The support folder opens
with a zip inside, and a browser tab opens a prefilled GitHub issue with the
version and the zip name in the body. Open the zip: it holds the log files, and
the log holds origins only, never page text, never full URLs, never anything you
typed.

If Rusty Muse ever crashes, the log gains a line `panic at <file>:<line>: <message>`
instead of ending mid sentence. If the page itself stops responding, a dialog
offers to reload it.

### 20. Download names

On muse.ai, start a download whose `Content-Disposition` name contains a slash or
a colon; the saved file has those characters removed and nothing else changed.
Then download the same file twice in a row: the second is `name (1).ext`, and a
third download started after the first finishes is not numbered for the first
one's sake.

### 21. Page zoom

Pick 150 percent from the tray **Zoom** menu: the page grows at once and the
checkmark moves to that item. Click into a text field and type; the page still
takes input. With **Enable destroy** ticked, hide the window, wait past the
destroy threshold (step 8), then press `Ctrl+Alt+M`: the window comes back at
150 percent, not at 100. Inside the
window, `Ctrl+=` steps up to 175 percent, `Ctrl+-` steps back to 150 and `Ctrl+0`
returns to 100. The ladder ends at 250 percent: pick 250 and `Ctrl+=` holds
there. The log holds one `zoom` line per change. Quit, start Rusty Muse again:
the last zoom is still there. Then edit `zoom_factor` to `2.1` in the config
file and restart: the page opens at about 210 percent with no menu item checked.
Edit it to `9` and restart: it opens at 300 percent, the top of the accepted
range.

## Results

| # | Test | Pass or fail | Notes |
| --- | --- | --- | --- |
| 1 | First start and sign-in | | |
| 2 | Restart keeps the session | | |
| 3 | Close to tray, one time notice | | |
| 4 | External links | | |
| 5 | Downloads | | |
| 6 | Screenshot to clipboard | | |
| 7 | Hotkeys and fallbacks | | |
| 8 | Hide, suspend, destroy, summon | | |
| 9 | Enable destroy, both modes | | |
| 9b | Windows notification settings | | |
| 10 | Downloads folder and Start with Windows | | |
| 11 | Window geometry | | |
| 12 | Offline page | | |
| 13 | Config file | | |
| 14 | Log rotation | | |
| 15 | GPU acceleration off | | |
| 16 | Single instance | | |
| 17 | Uninstall keeps the profile | | |
| 18 | Automatic update prompt | | |
| 19 | Crash log and support zip | | |
| 20 | Download names | | |
| 21 | Page zoom | | |

Weight, filled in from Task Manager:

| Measure | This run | Limit |
| --- | --- | --- |
| Visible resting | MB | 780 MB |
| Hidden and suspended | MB, CPU % | 400 MB, 0% |
| Destroyed | MB | 25 MB |
| Summon from destroyed | seconds | 20 s |

## When something fails

Write the test number, the pass or fail, and what you saw. Then, with Rusty Muse
running, right click the tray and press **Save log for support**: a zip lands in
the support folder and a prefilled GitHub issue opens in your browser. Attach the
zip to that issue and send it. The log records origins only, never page text,
never full URLs and never anything you typed. The zip is not uploaded for you.
