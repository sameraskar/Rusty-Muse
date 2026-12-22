---
name: Bug report
about: Something in Rusty Muse does not work as described
title: ""
labels: bug
assignees: ""
---

## App version

Which release did you install? For example `1.1.6` or `1.2.0-beta.2`, and the
installer/package format (`.exe`, `.deb`, or `.AppImage`).

## Operating system

- **Windows**: Press Win+R, run `winver`, and write the version line, for example
  "Windows 11 Pro 24H2 (26100)".
- **Linux**: Distro and version, desktop environment, and session type
  (`echo $XDG_SESSION_TYPE` prints `x11` or `wayland`). Note GPU driver if relevant
  (e.g. proprietary NVIDIA, Intel, AMD).

## What you clicked

The steps that lead to the problem, in order. Name the page or feature on
muse.ai if it matters, and say whether you used the tray menu, Rusty Options,
a hotkey, or the window.

## What happened

What you saw, and what you expected instead. If the window was blank, or a link
or download did nothing, say so.

## Log tail

Open the logs folder and copy the last 30 to 50 lines of `muse.log`:

- **Windows**: `%LOCALAPPDATA%\com.samer.musewrapper\logs\muse.log`
- **Linux**: `~/.config/com.samer.musewrapper/logs/muse.log`

The log records hosts and origins only, never page text and never anything you
typed. Even so, **read the tail before you post it and remove anything personal**:
paths, file names, account names or anything else you would rather not publish.

```
paste the log tail here
```
