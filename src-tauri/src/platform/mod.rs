//! The small platform surface shared by the window, tray and webview code.
//!
//! Windows keeps its WebView2 and Win32 paths behind `cfg(windows)`.
//! Linux uses WebKitGTK and GTK behind `cfg(target_os = "linux")`.
//! Only Windows and Linux are implemented targets in this crate.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
