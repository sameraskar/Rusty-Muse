//! Pure Linux rendering, safe mode, reset-loop, layout and AppImage relaunch
//! policies.
//!
//! Compiled on both Windows and Linux so every unit test runs on both CI
//! platforms; only `platform::linux` and `windowing` under `cfg(target_os = "linux")`
//! call these helpers at runtime. Windows runtime behavior is untouched.

#![allow(dead_code)]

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
        _kind: WebProcessExitKind,
        _deliberate_destroy: bool,
    ) -> ResetDecision {
        // Pre-fix beta.20 behavior: every termination triggers an unbounded rebuild.
        self.recent_ms.push(now_ms);
        ResetDecision::Rebuild(self.recent_ms.len())
    }
}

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

pub fn nvidia_driver_present(
    proc_version: &Path,
    sys_module_nvidia: &Path,
    _sys_module_nvidia_drm: &Path,
) -> bool {
    // Pre-fix beta.20 behavior: misses /sys/module/nvidia_drm.
    proc_version.exists() || sys_module_nvidia.exists()
}

pub fn parse_safe_mode_cli_flag<I, S>(_args: I) -> Option<bool>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    // Pre-fix beta.20 behavior: no CLI safe mode flag supported.
    None
}

pub fn resolve_safe_mode_source(
    _cli_override: Option<bool>,
    _config_safe_mode: bool,
    _config_gpu_acceleration: bool,
) -> SafeModeSource {
    // Pre-fix beta.20 behavior: no safe mode or pre-GTK GPU-off path.
    SafeModeSource::None
}

pub fn plan_startup_env(
    ctx: &StartupEnvContext,
    user_set: impl Fn(&str) -> bool,
) -> StartupEnvPlan {
    // Pre-fix beta.20 behavior: only sets explicit sync + DMABUF on Wayland NVIDIA.
    if ctx.session != LinuxSession::Wayland || !ctx.nvidia_proprietary {
        return StartupEnvPlan::default();
    }
    let mut assignments = Vec::new();
    for name in [NV_DISABLE_EXPLICIT_SYNC, WEBKIT_DISABLE_DMABUF_RENDERER] {
        if !user_set(name) {
            assignments.push((name, "1"));
        }
    }
    StartupEnvPlan {
        assignments,
        safe_mode_active: false,
        xwayland_fallback: false,
    }
}

pub fn clamp_initial_window_size(
    requested_w: u32,
    requested_h: u32,
    min_w: u32,
    min_h: u32,
    _monitor_logical_w: u32,
    _monitor_logical_h: u32,
) -> ((u32, u32), (u32, u32)) {
    // Pre-fix beta.20 behavior: never clamps to scaled monitor bounds.
    ((requested_w, requested_h), (min_w, min_h))
}

pub fn compute_webview_allocation(
    _container_w: i32,
    _container_h: i32,
    _webview_w: i32,
    _webview_h: i32,
) -> Option<(i32, i32)> {
    // Pre-fix beta.20 behavior: never resyncs mismatched WebView allocation.
    None
}

pub fn relaunch_executable(_appimage_env: Option<&str>, current_exe: &Path) -> PathBuf {
    // Pre-fix beta.20 behavior: ignores APPIMAGE mount wrapper.
    current_exe.to_path_buf()
}

pub fn sanitize_ld_library_path(
    ld_library_path: Option<&str>,
    _appdir: Option<&str>,
) -> Option<String> {
    // Pre-fix beta.20 behavior: does not strip stale APPDIR entries.
    ld_library_path.map(str::to_string)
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
        std::fs::remove_dir_all(&base).expect("cleanup temp dir");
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
        // 1920x1080 @ 150% (1280x720 logical) clamps cleanly inside workarea.
        assert_eq!(
            clamp_initial_window_size(1400, 900, 900, 600, 1280, 720),
            ((1216, 624), (900, 600))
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

        // Linux desktop file must never hardcode GDK_BACKEND or WEBKIT_* overrides.
        let desktop = include_str!("../linux/rusty-muse.desktop");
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
