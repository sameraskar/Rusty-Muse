//! Pure Linux rendering, safe mode, reset-loop, layout and AppImage relaunch
//! policies.
//!
//! Compiled on both Windows and Linux so every unit test runs on both CI
//! platforms; only `platform::linux` and `windowing` under `cfg(target_os = "linux")`
//! call these helpers at runtime. Windows runtime behavior is untouched.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::{Path, PathBuf};

pub const NV_DISABLE_EXPLICIT_SYNC: &str = "__NV_DISABLE_EXPLICIT_SYNC";
pub const WEBKIT_DISABLE_DMABUF_RENDERER: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
pub const WEBKIT_DISABLE_COMPOSITING_MODE: &str = "WEBKIT_DISABLE_COMPOSITING_MODE";
pub const GDK_BACKEND: &str = "GDK_BACKEND";

pub const SAFE_MODE_ARG: &str = "--safe-mode";
pub const LINUX_SAFE_MODE_ARG: &str = "--linux-safe-mode";
pub const NO_SAFE_MODE_ARG: &str = "--no-safe-mode";

/// Three unexpected web process terminations inside 30 seconds indicate a
/// renderer reset loop rather than an isolated crash.
pub const RESET_LOOP_LIMIT: usize = 3;
pub const RESET_LOOP_WINDOW_SECS: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxSession {
    Wayland,
    X11,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeModeSource {
    None,
    CliFlag,
    ConfigSafeMode,
    ConfigGpuOff,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupEnvContext {
    pub session: LinuxSession,
    pub nvidia_proprietary: bool,
    pub has_x11_display: bool,
    pub safe_mode_source: SafeModeSource,
    pub is_appimage: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupEnvPlan {
    pub assignments: Vec<(&'static str, &'static str)>,
    pub safe_mode_active: bool,
    pub xwayland_fallback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebProcessExitKind {
    Crashed,
    ExceededMemoryLimit,
    TerminatedByApi,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetDecision {
    Ignore,
    Rebuild(usize),
    StopAndRecover {
        recent_count: usize,
        window_secs: u64,
    },
}

#[derive(Clone, Debug, Default)]
pub struct ResetLoopTracker {
    recent_ms: Vec<u64>,
}

impl ResetLoopTracker {
    pub fn new() -> Self {
        Self {
            recent_ms: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.recent_ms.clear();
    }

    pub fn record(
        &mut self,
        now_ms: u64,
        kind: WebProcessExitKind,
        deliberate_destroy: bool,
    ) -> ResetDecision {
        if deliberate_destroy || kind == WebProcessExitKind::TerminatedByApi {
            return ResetDecision::Ignore;
        }
        let window_ms = RESET_LOOP_WINDOW_SECS * 1000;
        self.recent_ms
            .retain(|&ts| now_ms.saturating_sub(ts) <= window_ms);
        self.recent_ms.push(now_ms);
        let recent_count = self.recent_ms.len();
        if recent_count >= RESET_LOOP_LIMIT {
            ResetDecision::StopAndRecover {
                recent_count,
                window_secs: RESET_LOOP_WINDOW_SECS,
            }
        } else {
            ResetDecision::Rebuild(recent_count)
        }
    }
}

/// Detects the active Linux display session, honoring an explicit `GDK_BACKEND`
/// first so `GDK_BACKEND=x11` on a Wayland desktop is treated as X11.
pub fn detect_session(
    session_type: Option<&str>,
    wayland_display: Option<&str>,
    gdk_backend: Option<&str>,
) -> LinuxSession {
    if let Some(backend) = gdk_backend.map(str::trim).filter(|value| !value.is_empty()) {
        let first = backend.split(',').next().map(str::trim).unwrap_or_default();
        return if first.eq_ignore_ascii_case("wayland") {
            LinuxSession::Wayland
        } else if first.eq_ignore_ascii_case("x11") {
            LinuxSession::X11
        } else {
            LinuxSession::Other
        };
    }
    if let Some(value) = session_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return if value.eq_ignore_ascii_case("wayland") {
            LinuxSession::Wayland
        } else if value.eq_ignore_ascii_case("x11") {
            LinuxSession::X11
        } else {
            LinuxSession::Other
        };
    }
    if wayland_display.is_some_and(|value| !value.trim().is_empty()) {
        LinuxSession::Wayland
    } else {
        LinuxSession::Other
    }
}

/// Proprietary NVIDIA driver detection via `/proc/driver/nvidia/version`,
/// `/sys/module/nvidia`, or `/sys/module/nvidia_drm`.
pub fn nvidia_driver_present(
    proc_version: &Path,
    sys_module_nvidia: &Path,
    sys_module_nvidia_drm: &Path,
) -> bool {
    proc_version.exists() || sys_module_nvidia.exists() || sys_module_nvidia_drm.exists()
}

/// Parses `--safe-mode`, `--linux-safe-mode`, or `--no-safe-mode` from process
/// arguments. Returns `None` when no safe-mode CLI switch was passed.
pub fn parse_safe_mode_cli_flag<I, S>(args: I) -> Option<bool>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut choice = None;
    for arg in args {
        let value = arg.as_ref();
        if value == SAFE_MODE_ARG || value == LINUX_SAFE_MODE_ARG {
            choice = Some(true);
        } else if value == NO_SAFE_MODE_ARG {
            choice = Some(false);
        }
    }
    choice
}

/// Resolves whether safe mode or software rendering was requested via CLI or
/// config. `--no-safe-mode` overrides persisted safe-mode config for that run.
pub fn resolve_safe_mode_source(
    cli_override: Option<bool>,
    config_safe_mode: bool,
    config_gpu_acceleration: bool,
) -> SafeModeSource {
    match cli_override {
        Some(true) => SafeModeSource::CliFlag,
        Some(false) => SafeModeSource::None,
        None if config_safe_mode => SafeModeSource::ConfigSafeMode,
        None if !config_gpu_acceleration => SafeModeSource::ConfigGpuOff,
        None => SafeModeSource::None,
    }
}

fn push_if_unset(
    assignments: &mut Vec<(&'static str, &'static str)>,
    name: &'static str,
    value: &'static str,
    user_set: &impl Fn(&str) -> bool,
) -> bool {
    if user_set(name) {
        return false;
    }
    assignments.push((name, value));
    true
}

/// Decides which pre-GTK environment switches to apply on Linux.
///
/// Guardrails:
/// - Popular distros on Intel/AMD/Nouveau Wayland or any GPU on X11 receive
///   zero environment overrides by default.
/// - Wayland + proprietary NVIDIA disables explicit sync, DMA-BUF, and
///   accelerated compositing so WebKitGTK avoids white/cropped frames and
///   WebProcess crashes, without forcing `GDK_BACKEND=x11`.
/// - Explicit Safe Mode (`--safe-mode` or `config.linux_safe_mode`) forces
///   software rendering and falls back to `GDK_BACKEND=x11` only on Wayland
///   when an X11 `DISPLAY` (XWayland) is available.
/// - Any variable already set by the user always wins and is never overwritten.
pub fn plan_startup_env(
    ctx: &StartupEnvContext,
    user_set: impl Fn(&str) -> bool,
) -> StartupEnvPlan {
    let mut assignments = Vec::new();
    match ctx.safe_mode_source {
        SafeModeSource::CliFlag | SafeModeSource::ConfigSafeMode => {
            if ctx.nvidia_proprietary {
                push_if_unset(&mut assignments, NV_DISABLE_EXPLICIT_SYNC, "1", &user_set);
            }
            push_if_unset(
                &mut assignments,
                WEBKIT_DISABLE_DMABUF_RENDERER,
                "1",
                &user_set,
            );
            push_if_unset(
                &mut assignments,
                WEBKIT_DISABLE_COMPOSITING_MODE,
                "1",
                &user_set,
            );
            let xwayland_fallback = ctx.session == LinuxSession::Wayland
                && ctx.has_x11_display
                && push_if_unset(&mut assignments, GDK_BACKEND, "x11", &user_set);
            StartupEnvPlan {
                assignments,
                safe_mode_active: true,
                xwayland_fallback,
            }
        }
        SafeModeSource::ConfigGpuOff => {
            if ctx.nvidia_proprietary {
                push_if_unset(&mut assignments, NV_DISABLE_EXPLICIT_SYNC, "1", &user_set);
            }
            push_if_unset(
                &mut assignments,
                WEBKIT_DISABLE_DMABUF_RENDERER,
                "1",
                &user_set,
            );
            push_if_unset(
                &mut assignments,
                WEBKIT_DISABLE_COMPOSITING_MODE,
                "1",
                &user_set,
            );
            StartupEnvPlan {
                assignments,
                safe_mode_active: false,
                xwayland_fallback: false,
            }
        }
        SafeModeSource::None => {
            if ctx.session == LinuxSession::Wayland && ctx.nvidia_proprietary {
                push_if_unset(&mut assignments, NV_DISABLE_EXPLICIT_SYNC, "1", &user_set);
                push_if_unset(
                    &mut assignments,
                    WEBKIT_DISABLE_DMABUF_RENDERER,
                    "1",
                    &user_set,
                );
                push_if_unset(
                    &mut assignments,
                    WEBKIT_DISABLE_COMPOSITING_MODE,
                    "1",
                    &user_set,
                );
            }
            StartupEnvPlan {
                assignments,
                safe_mode_active: false,
                xwayland_fallback: false,
            }
        }
    }
}

/// Clamps initial logical window `(width, height)` and `(min_w, min_h)` inside
/// the monitor's logical bounds on Linux, preventing Wayland compositors from
/// clamping oversized hidden windows under fractional scaling while leaving
/// standard 1080p/1440p displays untouched.
pub fn clamp_initial_window_size(
    requested_w: u32,
    requested_h: u32,
    min_w: u32,
    min_h: u32,
    monitor_logical_w: u32,
    monitor_logical_h: u32,
) -> ((u32, u32), (u32, u32)) {
    if monitor_logical_w == 0 || monitor_logical_h == 0 {
        return ((requested_w, requested_h), (min_w, min_h));
    }
    let max_w = monitor_logical_w.saturating_sub(64).max(320);
    let max_h = monitor_logical_h.saturating_sub(96).max(240);
    let eff_min_w = min_w.min(max_w);
    let eff_min_h = min_h.min(max_h);
    let width = requested_w.min(max_w).max(eff_min_w);
    let height = requested_h.min(max_h).max(eff_min_h);
    ((width, height), (eff_min_w, eff_min_h))
}

/// Returns the target `(width, height)` when the GTK WebView allocation
/// disagrees with its container's positive size, or `None` when already synced
/// or unmapped.
pub fn compute_webview_allocation(
    container_w: i32,
    container_h: i32,
    webview_w: i32,
    webview_h: i32,
) -> Option<(i32, i32)> {
    if container_w <= 0 || container_h <= 0 {
        return None;
    }
    if webview_w == container_w && webview_h == container_h {
        return None;
    }
    Some((container_w, container_h))
}

/// Prefers `$APPIMAGE` when relaunching an AppImage so the new process mounts
/// cleanly after the current FUSE mount exits; falls back to `current_exe`.
pub fn relaunch_executable(appimage_env: Option<&str>, current_exe: &Path) -> PathBuf {
    appimage_env
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| current_exe.to_path_buf())
}

/// Removes AppImage `$APPDIR`-scoped entries from `LD_LIBRARY_PATH` before
/// spawning a detached relaunch so the new process never inherits stale mount
/// paths while preserving any user-defined library paths.
pub fn sanitize_ld_library_path(
    ld_library_path: Option<&str>,
    appdir: Option<&str>,
) -> Option<String> {
    let raw = ld_library_path?;
    let prefix = appdir
        .map(|value| value.trim().trim_end_matches('/'))
        .filter(|value| !value.is_empty());
    let kept: Vec<&str> = raw
        .split(':')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter(|entry| {
            let Some(app_prefix) = prefix else {
                return true;
            };
            let normalized = entry.trim_end_matches('/');
            normalized != app_prefix
                && !normalized
                    .strip_prefix(app_prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(":"))
    }
}

/// Shell script used to wait for the current PID to exit (up to 30 seconds)
/// before launching the target executable in Safe Mode. Accepts arguments via
/// positional `"$@"` so spaces and shell metacharacters are never interpolated.
pub fn safe_mode_wait_script() -> &'static str {
    "pid=\"$1\"; shift; i=0; while kill -0 \"$pid\" 2>/dev/null && [ \"$i\" -lt 300 ]; do sleep 0.1; i=$((i+1)); done; exec \"$@\""
}

pub fn format_render_summary(ctx: &StartupEnvContext, plan: &StartupEnvPlan) -> String {
    let session = match ctx.session {
        LinuxSession::Wayland => "wayland",
        LinuxSession::X11 => "x11",
        LinuxSession::Other => "other",
    };
    let gpu = if ctx.nvidia_proprietary {
        "nvidia-proprietary"
    } else {
        "non-nvidia"
    };
    let mode = if plan.safe_mode_active {
        if plan.xwayland_fallback {
            "safe-mode (software + xwayland)"
        } else {
            "safe-mode (software)"
        }
    } else if !plan.assignments.is_empty() {
        "scoped-software"
    } else {
        "default"
    };
    format!("session={session}, gpu={gpu}, mode={mode}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(
        session: LinuxSession,
        nvidia_proprietary: bool,
        has_x11_display: bool,
        safe_mode_source: SafeModeSource,
        is_appimage: bool,
    ) -> StartupEnvContext {
        StartupEnvContext {
            session,
            nvidia_proprietary,
            has_x11_display,
            safe_mode_source,
            is_appimage,
        }
    }

    #[test]
    fn wayland_nvidia_scoping_disables_explicit_sync_dmabuf_and_compositing() {
        let context = ctx(
            LinuxSession::Wayland,
            true,
            true,
            SafeModeSource::None,
            true,
        );
        let plan = plan_startup_env(&context, |_| false);
        assert_eq!(
            plan.assignments,
            vec![
                (NV_DISABLE_EXPLICIT_SYNC, "1"),
                (WEBKIT_DISABLE_DMABUF_RENDERER, "1"),
                (WEBKIT_DISABLE_COMPOSITING_MODE, "1"),
            ]
        );
        assert!(!plan.safe_mode_active);
        assert!(!plan.xwayland_fallback);
        assert!(!plan.assignments.iter().any(|(k, _)| *k == GDK_BACKEND));
    }

    #[test]
    fn popular_distros_keep_zero_env_changes_by_default() {
        // Ubuntu GNOME Intel/AMD Wayland, Fedora KDE AMD/Intel Wayland,
        // Debian GNOME/KDE X11 (Intel, AMD, or NVIDIA), AppImage on Intel/AMD Wayland.
        let cases = [
            ctx(
                LinuxSession::Wayland,
                false,
                true,
                SafeModeSource::None,
                false,
            ),
            ctx(
                LinuxSession::Wayland,
                false,
                false,
                SafeModeSource::None,
                true,
            ),
            ctx(LinuxSession::X11, false, true, SafeModeSource::None, false),
            ctx(LinuxSession::X11, true, true, SafeModeSource::None, true),
            ctx(
                LinuxSession::Other,
                true,
                false,
                SafeModeSource::None,
                false,
            ),
        ];
        for case in cases {
            let plan = plan_startup_env(&case, |_| false);
            assert!(
                plan.assignments.is_empty(),
                "popular distro case {case:?} must keep zero env overrides, got {:?}",
                plan.assignments
            );
            assert!(!plan.safe_mode_active);
            assert!(!plan.xwayland_fallback);
        }
        // Explicit GDK_BACKEND=x11 on Wayland+NVIDIA is treated as X11 -> zero overrides.
        let x11_override = detect_session(Some("wayland"), Some("wayland-0"), Some("x11"));
        assert_eq!(x11_override, LinuxSession::X11);
        let override_ctx = ctx(x11_override, true, true, SafeModeSource::None, true);
        let plan = plan_startup_env(&override_ctx, |name| name == GDK_BACKEND);
        assert!(plan.assignments.is_empty());
    }

    #[test]
    fn user_env_vars_always_win_in_scoped_and_safe_modes() {
        // User overrides compositing in normal Wayland+NVIDIA launch.
        let scoped_ctx = ctx(
            LinuxSession::Wayland,
            true,
            true,
            SafeModeSource::None,
            true,
        );
        let scoped = plan_startup_env(&scoped_ctx, |n| n == WEBKIT_DISABLE_COMPOSITING_MODE);
        assert_eq!(
            scoped.assignments,
            vec![
                (NV_DISABLE_EXPLICIT_SYNC, "1"),
                (WEBKIT_DISABLE_DMABUF_RENDERER, "1"),
            ]
        );

        // User overrides GDK_BACKEND and DMABUF in Safe Mode -> user values win.
        let safe_ctx = ctx(
            LinuxSession::Wayland,
            true,
            true,
            SafeModeSource::CliFlag,
            true,
        );
        let safe = plan_startup_env(&safe_ctx, |name| {
            name == GDK_BACKEND || name == WEBKIT_DISABLE_DMABUF_RENDERER
        });
        assert!(safe.safe_mode_active);
        assert!(!safe.xwayland_fallback);
        assert_eq!(
            safe.assignments,
            vec![
                (NV_DISABLE_EXPLICIT_SYNC, "1"),
                (WEBKIT_DISABLE_COMPOSITING_MODE, "1"),
            ]
        );
    }

    #[test]
    fn nvidia_detection_checks_proc_nvidia_and_nvidia_drm() {
        let base =
            std::env::temp_dir().join(format!("rusty-muse-nv-drm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let proc_ver = base.join("proc/driver/nvidia/version");
        let sys_nv = base.join("sys/module/nvidia");
        let sys_drm = base.join("sys/module/nvidia_drm");

        assert!(!nvidia_driver_present(&proc_ver, &sys_nv, &sys_drm));

        std::fs::create_dir_all(&sys_drm).expect("create nvidia_drm dir");
        assert!(
            nvidia_driver_present(&proc_ver, &sys_nv, &sys_drm),
            "nvidia_drm module must count as proprietary NVIDIA driver"
        );
        std::fs::remove_dir_all(&sys_drm).expect("remove nvidia_drm dir");
        assert!(!nvidia_driver_present(&proc_ver, &sys_nv, &sys_drm));

        std::fs::create_dir_all(&sys_nv).expect("create nvidia dir");
        assert!(nvidia_driver_present(&proc_ver, &sys_nv, &sys_drm));
        std::fs::remove_dir_all(&sys_nv).expect("remove nvidia dir");

        let proc_parent = proc_ver.parent().expect("proc parent");
        std::fs::create_dir_all(proc_parent).expect("create proc parent");
        std::fs::write(&proc_ver, "NVRM").expect("write proc version");
        assert!(nvidia_driver_present(&proc_ver, &sys_nv, &sys_drm));

        std::fs::remove_dir_all(&base).expect("cleanup temp dir");
    }

    #[test]
    fn session_detection_honors_gdk_backend_before_xdg_and_wayland_display() {
        assert_eq!(
            detect_session(Some("wayland"), None, None),
            LinuxSession::Wayland
        );
        assert_eq!(
            detect_session(Some(" Wayland "), None, None),
            LinuxSession::Wayland
        );
        assert_eq!(
            detect_session(Some("x11"), Some("wayland-0"), None),
            LinuxSession::X11
        );
        assert_eq!(
            detect_session(Some(""), Some("wayland-0"), None),
            LinuxSession::Wayland
        );
        assert_eq!(
            detect_session(None, Some("wayland-0"), None),
            LinuxSession::Wayland
        );
        assert_eq!(detect_session(None, Some("  "), None), LinuxSession::Other);
        assert_eq!(detect_session(None, None, None), LinuxSession::Other);
        assert_eq!(
            detect_session(Some("wayland"), Some("wayland-0"), Some("x11")),
            LinuxSession::X11
        );
        assert_eq!(
            detect_session(Some("wayland"), Some("wayland-0"), Some("x11,wayland")),
            LinuxSession::X11
        );
        assert_eq!(
            detect_session(Some("x11"), None, Some("wayland")),
            LinuxSession::Wayland
        );
        assert_eq!(
            detect_session(Some("wayland"), Some("wayland-0"), Some("wayland,x11")),
            LinuxSession::Wayland
        );
    }

    #[test]
    fn safe_mode_cli_and_config_selection_rules() {
        assert_eq!(
            parse_safe_mode_cli_flag(["muse-wrapper", "--safe-mode"]),
            Some(true)
        );
        assert_eq!(
            parse_safe_mode_cli_flag(["muse-wrapper", "--linux-safe-mode"]),
            Some(true)
        );
        assert_eq!(
            parse_safe_mode_cli_flag(["muse-wrapper", "--no-safe-mode"]),
            Some(false)
        );
        assert_eq!(parse_safe_mode_cli_flag(["muse-wrapper"]), None);

        assert_eq!(
            resolve_safe_mode_source(Some(true), false, true),
            SafeModeSource::CliFlag
        );
        assert_eq!(
            resolve_safe_mode_source(Some(false), true, false),
            SafeModeSource::None
        );
        assert_eq!(
            resolve_safe_mode_source(None, true, true),
            SafeModeSource::ConfigSafeMode
        );
        assert_eq!(
            resolve_safe_mode_source(None, false, false),
            SafeModeSource::ConfigGpuOff
        );
        assert_eq!(
            resolve_safe_mode_source(None, false, true),
            SafeModeSource::None
        );

        // Safe mode on Wayland + DISPLAY uses software + XWayland fallback.
        let c1 = ctx(
            LinuxSession::Wayland,
            false,
            true,
            SafeModeSource::CliFlag,
            true,
        );
        let safe_wl_x11 = plan_startup_env(&c1, |_| false);
        assert!(safe_wl_x11.safe_mode_active);
        assert!(safe_wl_x11.xwayland_fallback);
        assert_eq!(
            safe_wl_x11.assignments,
            vec![
                (WEBKIT_DISABLE_DMABUF_RENDERER, "1"),
                (WEBKIT_DISABLE_COMPOSITING_MODE, "1"),
                (GDK_BACKEND, "x11"),
            ]
        );

        // Pure Wayland without DISPLAY must NOT force GDK_BACKEND=x11.
        let c2 = ctx(
            LinuxSession::Wayland,
            true,
            false,
            SafeModeSource::ConfigSafeMode,
            true,
        );
        let safe_wl_only = plan_startup_env(&c2, |_| false);
        assert!(safe_wl_only.safe_mode_active);
        assert!(!safe_wl_only.xwayland_fallback);
        assert_eq!(
            safe_wl_only.assignments,
            vec![
                (NV_DISABLE_EXPLICIT_SYNC, "1"),
                (WEBKIT_DISABLE_DMABUF_RENDERER, "1"),
                (WEBKIT_DISABLE_COMPOSITING_MODE, "1"),
            ]
        );

        // Config GPU-off applies software WebKit vars without forcing XWayland.
        let c3 = ctx(
            LinuxSession::Wayland,
            false,
            true,
            SafeModeSource::ConfigGpuOff,
            false,
        );
        let gpu_off = plan_startup_env(&c3, |_| false);
        assert!(!gpu_off.safe_mode_active);
        assert!(!gpu_off.xwayland_fallback);
        assert_eq!(
            gpu_off.assignments,
            vec![
                (WEBKIT_DISABLE_DMABUF_RENDERER, "1"),
                (WEBKIT_DISABLE_COMPOSITING_MODE, "1"),
            ]
        );
    }

    #[test]
    fn reset_loop_cap_stops_repeated_crashes_and_ignores_api_or_destroy() {
        let mut tracker = ResetLoopTracker::new();

        // Intentional API stop or deliberate destroy never triggers rebuild or loop cap.
        assert_eq!(
            tracker.record(1_000, WebProcessExitKind::TerminatedByApi, false),
            ResetDecision::Ignore
        );
        assert_eq!(
            tracker.record(2_000, WebProcessExitKind::Crashed, true),
            ResetDecision::Ignore
        );

        // First two crashes inside 30s rebuild normally.
        assert_eq!(
            tracker.record(10_000, WebProcessExitKind::Crashed, false),
            ResetDecision::Rebuild(1)
        );
        assert_eq!(
            tracker.record(15_000, WebProcessExitKind::ExceededMemoryLimit, false),
            ResetDecision::Rebuild(2)
        );
        // Third crash inside 30s stops the loop and opens recovery UI.
        assert_eq!(
            tracker.record(20_000, WebProcessExitKind::Crashed, false),
            ResetDecision::StopAndRecover {
                recent_count: 3,
                window_secs: RESET_LOOP_WINDOW_SECS,
            }
        );

        // After the 30s window elapses, old crashes are pruned and a fresh crash rebuilds.
        assert_eq!(
            tracker.record(60_000, WebProcessExitKind::Crashed, false),
            ResetDecision::Rebuild(1)
        );

        // Explicit reset clears crash history (used when user clicks Retry).
        tracker.reset();
        assert_eq!(
            tracker.record(61_000, WebProcessExitKind::Crashed, false),
            ResetDecision::Rebuild(1)
        );
    }

    #[test]
    fn initial_window_size_clamps_for_fractional_scaling_and_keeps_1080p_default() {
        // 1920x1080 @ 100% keeps default 1400x900 untouched.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 1920, 1080),
            ((1400, 900), (900, 600))
        );
        // 2560x1440 @ 100% keeps default 1400x900 untouched.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 2560, 1440),
            ((1400, 900), (900, 600))
        );
        // 1920x1080 @ 125% (1536x864 logical) keeps default 1400x768 clamped vertically.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 1536, 864),
            ((1400, 768), (900, 600))
        );
        // 2560x1440 @ 125% (2048x1152 logical) keeps default 1400x900 untouched.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 2048, 1152),
            ((1400, 900), (900, 600))
        );
        // 1920x1080 @ 150% (1280x720 logical) clamps cleanly inside workarea.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 1280, 720),
            ((1216, 624), (900, 600))
        );
        // 3840x2160 @ 150% (2560x1440 logical) keeps default 1400x900 untouched.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 2560, 1440),
            ((1400, 900), (900, 600))
        );
        // 3840x2160 @ 200% (1920x1080 logical) keeps default 1400x900 untouched.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 1920, 1080),
            ((1400, 900), (900, 600))
        );
        // 1920x1080 @ 175% (1097x617 logical) clamps both size and min height.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 1097, 617),
            ((1033, 521), (900, 521))
        );
        // Unknown monitor leaves requested size untouched.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 0, 0),
            ((1400, 900), (900, 600))
        );
    }

    #[test]
    fn webview_allocation_resyncs_only_on_positive_mismatch() {
        // Cropped 35-40% right + bottom mismatch triggers explicit allocation sync.
        assert_eq!(
            compute_webview_allocation(1280, 720, 800, 450),
            Some((1280, 720))
        );
        // Matching allocation needs no extra allocate pass.
        assert_eq!(compute_webview_allocation(1280, 720, 1280, 720), None);
        // Zero/unmapped container must never allocate invalid bounds.
        assert_eq!(compute_webview_allocation(0, 720, 800, 450), None);
        assert_eq!(compute_webview_allocation(1280, 0, 800, 450), None);
    }

    #[test]
    fn appimage_relaunch_and_packaging_env_rules() {
        // Relaunch prefers APPIMAGE over temporary FUSE mount current_exe.
        let mount_exe = Path::new("/tmp/.mount_RustyM123/usr/bin/muse-wrapper");
        let appimage = "/home/tester/Rusty-Muse-1.2.0-beta.21-Linux-x64.AppImage";
        assert_eq!(
            relaunch_executable(Some(appimage), mount_exe),
            PathBuf::from(appimage)
        );
        assert_eq!(
            relaunch_executable(Some("   "), mount_exe),
            mount_exe.to_path_buf()
        );
        let fallback = relaunch_executable(None, mount_exe);
        assert_eq!(fallback, mount_exe.to_path_buf());

        // Sanitize LD_LIBRARY_PATH drops APPDIR-scoped paths while keeping user paths.
        let raw = "/tmp/.mount_RustyM123/usr/lib:/usr/local/lib:/tmp/.mount_RustyM123/lib";
        let appdir = "/tmp/.mount_RustyM123";
        let cleaned = sanitize_ld_library_path(Some(raw), Some(appdir));
        assert_eq!(cleaned, Some("/usr/local/lib".to_string()));
        let only_appdir = sanitize_ld_library_path(
            Some("/tmp/.mount_RustyM123/usr/lib"),
            Some("/tmp/.mount_RustyM123/"),
        );
        assert_eq!(only_appdir, None);

        // Packaging workflows must verify AppRun does not hardcode GDK_BACKEND or WEBKIT_*.
        let build_yml = include_str!("../../.github/workflows/build.yml");
        let beta_release_yml = include_str!("../../.github/workflows/beta-release.yml");
        assert!(
            build_yml.contains("AppRun") && build_yml.contains("WEBKIT_DISABLE_"),
            "build.yml must check AppImage AppRun does not hardcode WebKit/GDK env overrides"
        );
        assert!(
            beta_release_yml.contains("AppRun") && beta_release_yml.contains("WEBKIT_DISABLE_"),
            "beta-release.yml must check AppImage AppRun does not hardcode WebKit/GDK env overrides"
        );

        let script = safe_mode_wait_script();
        assert!(script.contains("300") && script.contains("exec \"$@\""));

        // Linux desktop file must never hardcode GDK_BACKEND or WEBKIT_* overrides,
        // and must expose a SafeMode desktop action reachable without WebKit.
        let desktop = include_str!("../linux/rusty-muse.desktop");
        assert!(
            desktop.contains("Actions=SafeMode;")
                && desktop.contains("[Desktop Action SafeMode]")
                && desktop.contains("--safe-mode"),
            "rusty-muse.desktop must include SafeMode desktop action"
        );
        for forbidden in [
            GDK_BACKEND,
            WEBKIT_DISABLE_DMABUF_RENDERER,
            WEBKIT_DISABLE_COMPOSITING_MODE,
            NV_DISABLE_EXPLICIT_SYNC,
        ] {
            assert!(
                !desktop.contains(forbidden),
                "rusty-muse.desktop must not hardcode {forbidden}"
            );
        }
    }

    #[test]
    fn options_ui_wires_linux_only_safe_mode_toggle() {
        let html = include_str!("../../ui/options.html");
        let js = include_str!("../../ui/options.js");
        assert!(
            html.contains(r#"id="linux-safe-mode-group""#)
                && html.contains(r#"id="linux-safe-mode""#),
            "options.html must define the Linux-only safe mode toggle"
        );
        assert!(
            js.contains("linux_safe_mode") && js.contains(r#"state.platform === "linux""#),
            "options.js must expose linux_safe_mode only on Linux"
        );
    }
}
