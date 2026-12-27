//! Animated Bauhaus RM line icon controller for tray and window/taskbar icons.
//!
//! Pre-rendered morph frames (41 transparent frames from Design 1 to Design 2
//! at 16, 32 and 48 px) are embedded in the binary and decoded once on first
//! use into memory. No WebView, no page injection, no network, no new
//! permissions and no busy render loop: a single idle timer thread sleeps on a
//! Condvar until the next morph frame, hover replay, hourly animation, toggle
//! change or quit.

use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use tauri::image::Image;
use tauri::{AppHandle, Manager, WebviewWindow};

pub const FRAME_COUNT: usize = 41;
pub const DESIGN_1_FRAME: usize = 0;
pub const DESIGN_2_FRAME: usize = FRAME_COUNT - 1;
/// Time between consecutive morph frames. 40 steps x 55 ms = 2200 ms (within
/// the 2000 to 2400 ms target window).
pub const FRAME_STEP: Duration = Duration::from_millis(55);
pub const MORPH_DURATION: Duration = Duration::from_millis(55 * (FRAME_COUNT as u64 - 1));
/// Brief pause on Design 1 at startup so the taskbar and tray paint frame 0
/// before morphing into Design 2.
pub const STARTUP_SETTLE: Duration = Duration::from_millis(160);
/// Minimum cooldown between hover-triggered replays.
pub const HOVER_REST: Duration = Duration::from_secs(60);
/// Automatic replay interval while the app stays running.
pub const HOURLY_INTERVAL: Duration = Duration::from_secs(3600);

const FRAMES_BIN: &[u8] = include_bytes!("../icons/anim/frames.bin");
const FRAMES_MAGIC: &[u8; 4] = b"RMIA";
const FRAMES_VERSION: u8 = 1;
const FRAMES_SIZE_COUNT: u8 = 3;

#[derive(Debug)]
pub struct FrameBank {
    frames_16: Vec<Vec<u8>>,
    frames_32: Vec<Vec<u8>>,
    frames_48: Vec<Vec<u8>>,
}

impl FrameBank {
    pub fn image(&self, size: u16, frame: usize) -> Image<'static> {
        let index = frame.min(DESIGN_2_FRAME);
        let (actual_size, list) = match size {
            16 => (16u32, &self.frames_16),
            48 => (48u32, &self.frames_48),
            _ => (32u32, &self.frames_32),
        };
        Image::new_owned(list[index].clone(), actual_size, actual_size)
    }

    #[cfg(windows)]
    pub fn rgba_frame(&self, size: u16, frame: usize) -> (u32, &[u8]) {
        let index = frame.min(DESIGN_2_FRAME);
        let (actual_size, list) = match size {
            16 => (16u32, &self.frames_16),
            48 => (48u32, &self.frames_48),
            _ => (32u32, &self.frames_32),
        };
        (actual_size, &list[index])
    }
}

/// Decodes the embedded PackBits-style RGBA RLE archive (`icons/anim/frames.bin`).
pub fn decode_frames_bin(raw: &[u8]) -> Result<FrameBank, String> {
    if raw.len() < 8 {
        return Err("frames.bin truncated header".to_string());
    }
    if &raw[0..4] != FRAMES_MAGIC {
        return Err("frames.bin invalid magic".to_string());
    }
    if raw[4] != FRAMES_VERSION {
        return Err(format!("frames.bin unsupported version {}", raw[4]));
    }
    if usize::from(raw[5]) != FRAME_COUNT {
        return Err(format!("frames.bin unexpected frame count {}", raw[5]));
    }
    if raw[6] != FRAMES_SIZE_COUNT {
        return Err(format!("frames.bin unexpected size count {}", raw[6]));
    }

    let mut pos = 8usize;
    let mut frames_16 = None;
    let mut frames_32 = None;
    let mut frames_48 = None;

    for _ in 0..FRAMES_SIZE_COUNT {
        if pos + 2 > raw.len() {
            return Err("frames.bin truncated size header".to_string());
        }
        let size = u16::from_le_bytes([raw[pos], raw[pos + 1]]);
        pos += 2;
        let expected_rgba = usize::from(size) * usize::from(size) * 4;
        let mut frames = Vec::with_capacity(FRAME_COUNT);

        for frame_idx in 0..FRAME_COUNT {
            if pos + 4 > raw.len() {
                return Err(format!("frames.bin truncated len s={size} f={frame_idx}"));
            }
            let rle_len =
                u32::from_le_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]) as usize;
            pos += 4;
            if pos + rle_len > raw.len() {
                return Err(format!("frames.bin truncated data s={size} f={frame_idx}"));
            }
            let payload = &raw[pos..pos + rle_len];
            pos += rle_len;
            let rgba = decode_rgba_rle(payload, expected_rgba)?;
            frames.push(rgba);
        }

        match size {
            16 => frames_16 = Some(frames),
            32 => frames_32 = Some(frames),
            48 => frames_48 = Some(frames),
            other => return Err(format!("frames.bin unexpected icon size {other}")),
        }
    }

    if pos != raw.len() {
        let total = raw.len();
        return Err(format!("frames.bin trailing bytes: {pos} of {total}"));
    }

    Ok(FrameBank {
        frames_16: frames_16.ok_or_else(|| "frames.bin missing 16px block".to_string())?,
        frames_32: frames_32.ok_or_else(|| "frames.bin missing 32px block".to_string())?,
        frames_48: frames_48.ok_or_else(|| "frames.bin missing 48px block".to_string())?,
    })
}

fn decode_rgba_rle(payload: &[u8], expected_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(expected_bytes);
    let mut idx = 0usize;
    while idx < payload.len() {
        let ctrl = payload[idx];
        idx += 1;
        if ctrl >= 128 {
            let run = usize::from(ctrl - 127);
            if idx + 4 > payload.len() {
                return Err("frames.bin truncated RLE run".to_string());
            }
            let pixel = &payload[idx..idx + 4];
            idx += 4;
            for _ in 0..run {
                out.extend_from_slice(pixel);
            }
        } else {
            let count = (usize::from(ctrl) + 1) * 4;
            if idx + count > payload.len() {
                return Err("frames.bin truncated RLE literals".to_string());
            }
            out.extend_from_slice(&payload[idx..idx + count]);
            idx += count;
        }
    }
    if out.len() != expected_bytes {
        let got = out.len();
        return Err(format!(
            "frames.bin decoded {got}, expected {expected_bytes}"
        ));
    }
    Ok(out)
}

static FRAME_BANK: OnceLock<FrameBank> = OnceLock::new();

pub fn frame_bank() -> &'static FrameBank {
    FRAME_BANK.get_or_init(|| {
        decode_frames_bin(FRAMES_BIN).expect("embedded icon animation frames must decode")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimTargets {
    pub tray: bool,
    pub window: bool,
}

impl AnimTargets {
    pub fn any(self) -> bool {
        self.tray || self.window
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSwap {
    pub frame: usize,
    pub targets: AnimTargets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveMorph {
    next_frame: usize,
    next_step_at: Instant,
}

/// Pure, time-injected state machine for icon animation timing and guards.
#[derive(Debug)]
pub struct IconAnimState {
    enabled: bool,
    startup_played: bool,
    current_frame: usize,
    window_alive: bool,
    tray_available: bool,
    stopped: bool,
    rest_until: Option<Instant>,
    next_hourly: Instant,
    active_morph: Option<ActiveMorph>,
}

impl IconAnimState {
    pub fn new(
        now: Instant,
        enabled: bool,
        reduced_motion: bool,
        window_alive: bool,
        tray_available: bool,
    ) -> Self {
        let start_on_d1 = enabled && !reduced_motion && (tray_available || window_alive);
        Self {
            enabled,
            startup_played: false,
            current_frame: if start_on_d1 {
                DESIGN_1_FRAME
            } else {
                DESIGN_2_FRAME
            },
            window_alive,
            tray_available,
            stopped: false,
            rest_until: None,
            next_hourly: now + HOURLY_INTERVAL,
            active_morph: None,
        }
    }

    pub fn targets(&self) -> AnimTargets {
        AnimTargets {
            tray: self.tray_available,
            window: self.window_alive,
        }
    }

    #[cfg(test)]
    pub fn current_frame(&self) -> usize {
        self.current_frame
    }

    #[cfg(test)]
    pub fn is_playing(&self) -> bool {
        self.active_morph.is_some()
    }

    #[cfg(test)]
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    #[cfg(test)]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Triggers the one-time startup morph (Design 1 -> Design 2) and starts
    /// the initial 60-second hover rest and 1-hour auto-animation schedule.
    pub fn on_startup(&mut self, now: Instant, reduced_motion: bool) -> Option<FrameSwap> {
        if self.stopped || self.startup_played {
            return None;
        }
        self.startup_played = true;
        if !self.enabled || reduced_motion || !self.targets().any() {
            self.current_frame = DESIGN_2_FRAME;
            return None;
        }
        self.current_frame = DESIGN_1_FRAME;
        self.rest_until = Some(now + HOVER_REST);
        self.next_hourly = now + HOURLY_INTERVAL;
        self.active_morph = Some(ActiveMorph {
            next_frame: DESIGN_1_FRAME,
            next_step_at: now + STARTUP_SETTLE,
        });
        Some(FrameSwap {
            frame: DESIGN_1_FRAME,
            targets: self.targets(),
        })
    }

    /// Replays the morph on tray hover unless disabled, reduced motion is on,
    /// a morph is already running, or the 60-second rest period is still active.
    pub fn on_hover(&mut self, now: Instant, reduced_motion: bool) -> bool {
        if self.stopped
            || !self.enabled
            || reduced_motion
            || self.active_morph.is_some()
            || !self.targets().any()
        {
            return false;
        }
        if self.rest_until.is_some_and(|until| now < until) {
            return false;
        }
        self.rest_until = Some(now + HOVER_REST);
        self.active_morph = Some(ActiveMorph {
            next_frame: DESIGN_1_FRAME,
            next_step_at: now,
        });
        true
    }

    /// Advances an active morph or starts the hourly replay when due.
    pub fn poll_due(&mut self, now: Instant, reduced_motion: bool) -> Option<FrameSwap> {
        if self.stopped {
            return None;
        }
        if !self.enabled {
            self.active_morph = None;
            return None;
        }
        if reduced_motion {
            if now >= self.next_hourly {
                self.next_hourly = now + HOURLY_INTERVAL;
            }
            let was_active = self.active_morph.take().is_some();
            if was_active || self.current_frame != DESIGN_2_FRAME {
                self.current_frame = DESIGN_2_FRAME;
                if self.targets().any() {
                    return Some(FrameSwap {
                        frame: DESIGN_2_FRAME,
                        targets: self.targets(),
                    });
                }
            }
            return None;
        }

        if let Some(mut morph) = self.active_morph {
            if !self.targets().any() {
                self.active_morph = None;
                self.current_frame = DESIGN_2_FRAME;
                return None;
            }
            if now < morph.next_step_at {
                return None;
            }
            let frame = morph.next_frame.min(DESIGN_2_FRAME);
            self.current_frame = frame;
            if frame >= DESIGN_2_FRAME {
                self.active_morph = None;
            } else {
                morph.next_frame = frame + 1;
                morph.next_step_at = now + FRAME_STEP;
                self.active_morph = Some(morph);
            }
            return Some(FrameSwap {
                frame,
                targets: self.targets(),
            });
        }

        if now >= self.next_hourly {
            self.next_hourly = now + HOURLY_INTERVAL;
            if !self.targets().any() {
                return None;
            }
            self.current_frame = DESIGN_1_FRAME;
            self.rest_until = Some(now + HOVER_REST);
            self.active_morph = Some(ActiveMorph {
                next_frame: 1,
                next_step_at: now + FRAME_STEP,
            });
            return Some(FrameSwap {
                frame: DESIGN_1_FRAME,
                targets: self.targets(),
            });
        }

        None
    }

    /// Time until the next morph frame or hourly trigger, or `None` when no
    /// timer needs to wake (stopped or animation toggle off).
    pub fn next_wakeup(&self, now: Instant) -> Option<Duration> {
        if self.stopped || !self.enabled {
            return None;
        }
        let deadline = match self.active_morph {
            Some(morph) => morph.next_step_at,
            None => self.next_hourly,
        };
        Some(deadline.saturating_duration_since(now))
    }

    /// Applies the Options toggle. Turning off stops any active morph and
    /// restores Design 2 immediately.
    pub fn set_enabled(&mut self, now: Instant, enabled: bool) -> Option<FrameSwap> {
        if self.stopped {
            return None;
        }
        self.enabled = enabled;
        if !enabled {
            self.active_morph = None;
            self.current_frame = DESIGN_2_FRAME;
            if self.targets().any() {
                return Some(FrameSwap {
                    frame: DESIGN_2_FRAME,
                    targets: self.targets(),
                });
            }
            return None;
        }
        self.next_hourly = now + HOURLY_INTERVAL;
        None
    }

    pub fn on_window_destroyed(&mut self) {
        self.window_alive = false;
    }

    pub fn on_window_created(&mut self) -> usize {
        self.window_alive = true;
        self.current_frame
    }

    pub fn on_quit(&mut self) {
        self.stopped = true;
        self.active_morph = None;
    }
}

struct Controller {
    state: Mutex<IconAnimState>,
    cvar: Condvar,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

static CONTROLLER: OnceLock<Controller> = OnceLock::new();

fn is_stopped() -> bool {
    CONTROLLER
        .get()
        .and_then(|ctrl| ctrl.state.lock().ok().map(|s| s.stopped))
        .unwrap_or(false)
}

/// Initial tray icon at startup: Design 1 if startup morph will run, else
/// static Design 2.
pub fn initial_tray_icon(enabled: bool, reduced_motion: bool) -> Image<'static> {
    let frame = if enabled && !reduced_motion {
        DESIGN_1_FRAME
    } else {
        DESIGN_2_FRAME
    };
    let (tray_size, _) = crate::platform::preferred_icon_sizes();
    frame_bank().image(tray_size, frame)
}

/// Applies the permanent static Design 2 icon (both `ICON_BIG` and `ICON_SMALL`
/// on Windows) to secondary local windows such as Rusty Options, Update, and
/// Tunnel Reconnect.
pub fn set_static_window_icon(window: &WebviewWindow) {
    crate::platform::set_window_icon_frame(window, DESIGN_2_FRAME);
}

/// Applies the appropriate initial or current icon to a newly created main
/// window and resumes window swaps if the window was previously destroyed.
pub fn on_window_created(window: &WebviewWindow, enabled: bool) {
    let frame = if let Some(ctrl) = CONTROLLER.get() {
        ctrl.state
            .lock()
            .map(|mut state| state.on_window_created())
            .unwrap_or(DESIGN_2_FRAME)
    } else if enabled && !crate::platform::prefers_reduced_motion() {
        DESIGN_1_FRAME
    } else {
        DESIGN_2_FRAME
    };
    crate::platform::set_window_icon_frame(window, frame);
}

/// Pauses window icon swaps while the window is destroyed to tray; tray swaps
/// continue on hover and hourly ticks.
pub fn on_window_destroyed() {
    if let Some(ctrl) = CONTROLLER.get() {
        if let Ok(mut state) = ctrl.state.lock() {
            state.on_window_destroyed();
        }
    }
}

/// Starts the icon animation controller and triggers the one-time startup
/// morph. Safe to call once during app setup.
pub fn start(app: AppHandle, enabled: bool, window_alive: bool, tray_available: bool) {
    // Decode the embedded frame archive once up front so every swap is an
    // instant memory copy.
    let _ = frame_bank();
    let reduced_motion = crate::platform::prefers_reduced_motion();
    let now = Instant::now();
    let mut initial =
        IconAnimState::new(now, enabled, reduced_motion, window_alive, tray_available);
    let startup_swap = initial.on_startup(now, reduced_motion);

    let ctrl = Controller {
        state: Mutex::new(initial),
        cvar: Condvar::new(),
        worker: Mutex::new(None),
    };
    if CONTROLLER.set(ctrl).is_err() {
        return;
    }

    let morph_ms = MORPH_DURATION.as_millis();
    log::info!(
        "icon animation ready (enabled={enabled}, reduced={reduced_motion}, morph={morph_ms}ms)"
    );

    if let Some(swap) = startup_swap {
        apply_swap(&app, swap);
    }

    let handle = thread::Builder::new()
        .name("muse-icon-anim".to_string())
        .spawn(move || worker_loop(app));

    match handle {
        Ok(join_handle) => {
            if let Some(ctrl) = CONTROLLER.get() {
                if let Ok(mut slot) = ctrl.worker.lock() {
                    *slot = Some(join_handle);
                }
            }
        }
        Err(error) => {
            log::warn!("could not start icon animation thread: {error}");
        }
    }
}

/// Called from the tray hover (`TrayIconEvent::Enter`) callback.
pub fn on_tray_hover(_app: &AppHandle) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    let reduced = crate::platform::prefers_reduced_motion();
    let should_wake = ctrl
        .state
        .lock()
        .map(|mut state| state.on_hover(Instant::now(), reduced))
        .unwrap_or(false);
    if should_wake {
        ctrl.cvar.notify_all();
    }
}

/// Applies the Rusty Options toggle. Turning off stops any running morph
/// immediately and restores Design 2; turning on re-arms hover and hourly
/// animations.
pub fn set_enabled(app: &AppHandle, enabled: bool) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    let swap = ctrl
        .state
        .lock()
        .ok()
        .and_then(|mut state| state.set_enabled(Instant::now(), enabled));
    ctrl.cvar.notify_all();
    if let Some(swap) = swap {
        apply_swap(app, swap);
    }
}

/// Cancels all timers and joins the worker thread cleanly on quit.
pub fn stop() {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    if let Ok(mut state) = ctrl.state.lock() {
        state.on_quit();
    }
    ctrl.cvar.notify_all();
    let handle = ctrl.worker.lock().ok().and_then(|mut slot| slot.take());
    if let Some(handle) = handle {
        if handle.thread().id() != thread::current().id() {
            let _ = handle.join();
        }
    }
}

fn worker_loop(app: AppHandle) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    loop {
        let swap = {
            let mut state = match ctrl.state.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            if state.stopped {
                return;
            }
            let now = Instant::now();
            let reduced = crate::platform::prefers_reduced_motion();
            if let Some(swap) = state.poll_due(now, reduced) {
                Some(swap)
            } else {
                match state.next_wakeup(now) {
                    Some(wait) => {
                        if ctrl.cvar.wait_timeout(state, wait).is_err() {
                            return;
                        }
                    }
                    None => {
                        if ctrl.cvar.wait(state).is_err() {
                            return;
                        }
                    }
                }
                None
            }
        };
        if let Some(swap) = swap {
            apply_swap(&app, swap);
        }
    }
}

fn apply_swap(app: &AppHandle, swap: FrameSwap) {
    if !swap.targets.any() || is_stopped() {
        return;
    }
    let bank = frame_bank();
    let (tray_size, _) = crate::platform::preferred_icon_sizes();
    let tray_img = swap.targets.tray.then(|| bank.image(tray_size, swap.frame));
    let update_window = swap.targets.window;
    let frame = swap.frame;
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if is_stopped() {
            return;
        }
        if let Some(img) = tray_img {
            crate::tray::set_icon(&app_handle, img);
        }
        if update_window {
            if let Some(window) = app_handle.get_webview_window(crate::state::WINDOW_LABEL) {
                crate::platform::set_window_icon_frame(&window, frame);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain_morph(
        state: &mut IconAnimState,
        start: Instant,
        reduced: bool,
    ) -> (Vec<FrameSwap>, Instant) {
        let mut swaps = Vec::new();
        let mut now = start;
        for _ in 0..128 {
            if !state.is_playing() {
                break;
            }
            if let Some(wait) = state.next_wakeup(now) {
                now += wait;
            }
            if let Some(swap) = state.poll_due(now, reduced) {
                swaps.push(swap);
            }
        }
        (swaps, now)
    }

    #[test]
    fn decode_embedded_frames_bin_verifies_sizes_transparency_and_duration() {
        let bank = decode_frames_bin(FRAMES_BIN).expect("decode frames.bin");
        assert_eq!(bank.frames_16.len(), FRAME_COUNT);
        assert_eq!(bank.frames_32.len(), FRAME_COUNT);
        assert_eq!(bank.frames_48.len(), FRAME_COUNT);

        for (size, min_trans_pct, list) in [
            (16usize, 45usize, &bank.frames_16),
            (32usize, 60usize, &bank.frames_32),
            (48usize, 60usize, &bank.frames_48),
        ] {
            let expected_len = size * size * 4;
            let corners = [
                0,
                (size - 1) * 4,
                ((size - 1) * size) * 4,
                ((size - 1) * size + (size - 1)) * 4,
            ];
            for (idx, frame) in list.iter().enumerate() {
                assert_eq!(frame.len(), expected_len, "size {size} frame {idx} bytes");
                for offset in corners {
                    assert_eq!(frame[offset + 3], 0, "size {size} frame {idx} corner alpha");
                }
                let transparent = frame.chunks_exact(4).filter(|px| px[3] == 0).count();
                let pct = transparent * 100 / (size * size);
                assert!(
                    pct >= min_trans_pct,
                    "size {size} frame {idx} transparent {pct}% below {min_trans_pct}%"
                );
            }
            // Design 1 and Design 2 must be visibly distinct frames.
            assert_ne!(list[DESIGN_1_FRAME], list[DESIGN_2_FRAME], "s={size}");
        }

        // Morph duration stays at 2200 ms within the 2000 to 2400 ms range.
        let ms = MORPH_DURATION.as_millis();
        assert_eq!(ms, 2200);
        assert!((2000..=2400).contains(&ms), "morph {ms}ms outside range");
    }

    #[test]
    fn transparent_icons_meet_dark_and_light_taskbar_contrast_at_16px_and_32px() {
        fn lin(channel: f64) -> f64 {
            let c = channel / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        fn lum(r: f64, g: f64, b: f64) -> f64 {
            0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
        }
        fn contrast(a: f64, b: f64) -> f64 {
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }

        let bank = decode_frames_bin(FRAMES_BIN).expect("decode frames.bin");
        let lum_dark = lum(28.0, 28.0, 28.0);
        let lum_light = lum(243.0, 243.0, 243.0);

        for (size, list) in [(16usize, &bank.frames_16), (32usize, &bank.frames_32)] {
            for frame_idx in [DESIGN_1_FRAME, DESIGN_2_FRAME] {
                let mut sum_dark = 0.0;
                let mut sum_light = 0.0;
                let mut strong_fg = 0usize;
                for px in list[frame_idx].chunks_exact(4) {
                    if px[3] < 180 {
                        continue;
                    }
                    let af = f64::from(px[3]) / 255.0;
                    let r = f64::from(px[0]);
                    let g = f64::from(px[1]);
                    let b = f64::from(px[2]);
                    let ld = lum(
                        r * af + 28.0 * (1.0 - af),
                        g * af + 28.0 * (1.0 - af),
                        b * af + 28.0 * (1.0 - af),
                    );
                    let ll = lum(
                        r * af + 243.0 * (1.0 - af),
                        g * af + 243.0 * (1.0 - af),
                        b * af + 243.0 * (1.0 - af),
                    );
                    sum_dark += contrast(ld, lum_dark);
                    sum_light += contrast(ll, lum_light);
                    strong_fg += 1;
                }
                assert!(
                    strong_fg >= 30,
                    "size {size} frame {frame_idx} too few opaque strokes ({strong_fg})"
                );
                let mean_dark = sum_dark / strong_fg as f64;
                let mean_light = sum_light / strong_fg as f64;
                assert!(
                    mean_dark >= 3.0,
                    "size {size} frame {frame_idx} dark contrast {mean_dark:.2}:1 < 3.0:1"
                );
                assert!(
                    mean_light >= 3.0,
                    "size {size} frame {frame_idx} light contrast {mean_light:.2}:1 < 3.0:1"
                );
            }
        }
    }

    #[test]
    fn startup_morphs_once_from_design_1_to_design_2_and_stays_on_design_2() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        assert_eq!(state.current_frame(), DESIGN_1_FRAME);

        let first = state.on_startup(t0, false).expect("startup triggers morph");
        assert_eq!(first.frame, DESIGN_1_FRAME);
        let both = AnimTargets {
            tray: true,
            window: true,
        };
        assert_eq!(first.targets, both);
        // Second call to on_startup does nothing.
        assert!(state.on_startup(t0, false).is_none());

        let (swaps, end) = drain_morph(&mut state, t0, false);
        assert_eq!(swaps.len(), FRAME_COUNT);
        assert_eq!(swaps.first().unwrap().frame, DESIGN_1_FRAME);
        assert_eq!(swaps.last().unwrap().frame, DESIGN_2_FRAME);
        assert_eq!(state.current_frame(), DESIGN_2_FRAME);
        assert!(!state.is_playing());

        let elapsed = end.duration_since(t0);
        assert_eq!(elapsed, STARTUP_SETTLE + MORPH_DURATION);
    }

    #[test]
    fn hover_inside_60s_rest_is_ignored_and_hover_after_60s_animates() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        assert!(state.on_startup(t0, false).is_some());

        // Hover while morph is actively playing is ignored.
        assert!(!state.on_hover(t0 + Duration::from_millis(300), false));
        let (_, after_startup) = drain_morph(&mut state, t0, false);
        assert_eq!(state.current_frame(), DESIGN_2_FRAME);

        // Hover inside 60s rest window is ignored.
        assert!(!state.on_hover(after_startup + Duration::from_secs(10), false));
        assert!(!state.on_hover(t0 + Duration::from_secs(59), false));
        assert!(!state.is_playing());

        // Hover at or after 60s animates cleanly Design 1 -> Design 2.
        let t60 = t0 + HOVER_REST;
        assert!(state.on_hover(t60, false));
        assert!(state.is_playing());

        let (swaps, end) = drain_morph(&mut state, t60, false);
        assert_eq!(swaps.len(), FRAME_COUNT);
        assert_eq!(swaps.first().unwrap().frame, DESIGN_1_FRAME);
        assert_eq!(swaps.last().unwrap().frame, DESIGN_2_FRAME);
        assert_eq!(end.duration_since(t60), MORPH_DURATION);
        assert_eq!(state.current_frame(), DESIGN_2_FRAME);

        // Next hover must wait another 60s from t60.
        assert!(!state.on_hover(t60 + Duration::from_secs(59), false));
        assert!(state.on_hover(t60 + HOVER_REST, false));
    }

    #[test]
    fn hourly_timer_animates_and_resets_hover_rest() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        let _ = state.on_startup(t0, false);
        let (_, _) = drain_morph(&mut state, t0, false);

        // One second before the hour: nothing due yet.
        let before_hour = t0 + HOURLY_INTERVAL - Duration::from_secs(1);
        assert!(state.poll_due(before_hour, false).is_none());

        // At 1 hour: hourly morph begins on Design 1.
        let t_hour = t0 + HOURLY_INTERVAL;
        let start_swap = state.poll_due(t_hour, false).expect("hourly starts");
        assert_eq!(start_swap.frame, DESIGN_1_FRAME);
        let (rest_swaps, _) = drain_morph(&mut state, t_hour, false);
        assert_eq!(rest_swaps.last().unwrap().frame, DESIGN_2_FRAME);

        // Hover within 60s of the hourly replay is ignored because hourly reset rest.
        assert!(!state.on_hover(t_hour + Duration::from_secs(30), false));
        assert!(!state.on_hover(t_hour + Duration::from_secs(59), false));

        // Hover at 60s after the hourly replay animates again.
        assert!(state.on_hover(t_hour + HOVER_REST, false));
    }

    #[test]
    fn toggle_off_stops_all_animation_and_shows_design_2() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        let _ = state.on_startup(t0, false);
        // Step partway into the morph (frame 0 then frame 1).
        let t_step0 = t0 + STARTUP_SETTLE;
        let step0 = state.poll_due(t_step0, false).expect("frame 0");
        assert_eq!(step0.frame, DESIGN_1_FRAME);
        let mid = t_step0 + FRAME_STEP;
        let step1 = state.poll_due(mid, false).expect("frame 1");
        assert_eq!(step1.frame, 1);
        assert!(state.is_playing());

        // User toggles animation off in Options: stops immediately and restores Design 2.
        let restore = state.set_enabled(mid, false).expect("toggle off restores");
        assert_eq!(restore.frame, DESIGN_2_FRAME);
        assert!(!state.is_playing());
        assert!(!state.is_enabled());
        assert_eq!(state.current_frame(), DESIGN_2_FRAME);
        assert_eq!(state.next_wakeup(mid), None);

        // Neither hover nor hourly fires while off.
        assert!(!state.on_hover(t0 + Duration::from_secs(120), false));
        assert!(state.poll_due(t0 + HOURLY_INTERVAL * 2, false).is_none());
    }

    #[test]
    fn reduced_motion_suppresses_start_hover_and_hourly_animations() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, true, true, true);
        assert_eq!(state.current_frame(), DESIGN_2_FRAME);
        assert!(state.on_startup(t0, true).is_none());
        assert!(!state.on_hover(t0 + HOVER_REST, true));
        assert!(state.poll_due(t0 + HOURLY_INTERVAL, true).is_none());
        assert_eq!(state.current_frame(), DESIGN_2_FRAME);

        // If reduced motion turns on mid-morph, the morph stops and snaps to Design 2.
        let mut live = IconAnimState::new(t0, true, false, true, true);
        let _ = live.on_startup(t0, false);
        let snap = live.poll_due(t0 + STARTUP_SETTLE, true).expect("snaps");
        assert_eq!(snap.frame, DESIGN_2_FRAME);
        assert!(!live.is_playing());
    }

    #[test]
    fn window_destroyed_pauses_window_swaps_while_tray_still_animates() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        let _ = state.on_startup(t0, false);
        let (_, _) = drain_morph(&mut state, t0, false);

        // Window destroyed to tray.
        state.on_window_destroyed();
        let tray_only = AnimTargets {
            tray: true,
            window: false,
        };
        assert_eq!(state.targets(), tray_only);

        // Hover animates tray only.
        let t60 = t0 + HOVER_REST;
        assert!(state.on_hover(t60, false));
        let (hover_swaps, _) = drain_morph(&mut state, t60, false);
        assert_eq!(hover_swaps.len(), FRAME_COUNT);
        assert!(hover_swaps
            .iter()
            .all(|s| s.targets.tray && !s.targets.window));

        // Hourly also animates tray only.
        let t_hour = t0 + HOURLY_INTERVAL;
        let hourly = state.poll_due(t_hour, false).expect("hourly while gone");
        assert!(hourly.targets.tray && !hourly.targets.window);

        // Recreating window mid-morph resumes window swaps on the live frame.
        let resumed_frame = state.on_window_created();
        assert_eq!(resumed_frame, DESIGN_1_FRAME);
        let next = state.poll_due(t_hour + FRAME_STEP, false).expect("next");
        assert!(next.targets.tray && next.targets.window);
    }

    #[test]
    fn no_tray_desktop_never_targets_tray() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, false);
        let first = state.on_startup(t0, false).expect("window still morphs");
        let win_only = AnimTargets {
            tray: false,
            window: true,
        };
        assert_eq!(first.targets, win_only);
        let (swaps, _) = drain_morph(&mut state, t0, false);
        assert!(swaps.iter().all(|s| !s.targets.tray && s.targets.window));
    }

    #[test]
    fn quit_cancels_timers_and_blocks_all_future_triggers() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        let _ = state.on_startup(t0, false);
        assert!(state.is_playing());

        state.on_quit();
        assert!(state.is_stopped());
        assert!(!state.is_playing());
        assert_eq!(state.next_wakeup(t0), None);
        assert!(!state.on_hover(t0 + HOVER_REST * 2, false));
        assert!(state.poll_due(t0 + HOURLY_INTERVAL * 2, false).is_none());
        assert!(state.set_enabled(t0, true).is_none());
    }

    #[test]
    fn morph_sequence_dispatches_all_frames_to_window_and_tray_together() {
        let t0 = Instant::now();
        let mut state = IconAnimState::new(t0, true, false, true, true);
        let _ = state.on_startup(t0, false);
        let (startup_swaps, _) = drain_morph(&mut state, t0, false);
        let startup_frames: Vec<usize> = startup_swaps.iter().map(|s| s.frame).collect();
        let expected: Vec<usize> = (0..FRAME_COUNT).collect();
        assert_eq!(startup_frames, expected);
        assert!(startup_swaps
            .iter()
            .all(|s| s.targets.tray && s.targets.window));

        let t60 = t0 + HOVER_REST;
        assert!(state.on_hover(t60, false));
        let (hover_swaps, _) = drain_morph(&mut state, t60, false);
        let hover_frames: Vec<usize> = hover_swaps.iter().map(|s| s.frame).collect();
        assert_eq!(hover_frames, expected);
        assert!(hover_swaps
            .iter()
            .all(|s| s.targets.tray && s.targets.window));
    }
}
