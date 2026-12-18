//! The small platform surface shared by the window, tray and webview code.
//!
//! Windows keeps its WebView2 and Win32 paths untouched behind `cfg(windows)`.
//! Linux uses WebKitGTK and GTK behind `cfg(target_os = "linux")`. Anything
//! that is neither (macOS, for a later run) falls back to the Linux-free
//! neutral implementation so the crate stays portable where that is free.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
