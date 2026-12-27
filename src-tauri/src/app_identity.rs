#![cfg(windows)]
//! The Windows app identity a toast needs before Windows will show one.
//!
//! Windows addresses a toast by AppUserModelID and shows it only when that id
//! resolves to a registered app. For an unpackaged install the registration is
//! the Start Menu shortcut carrying System.AppUserModel.ID, plus the
//! HKCU AppUserModelId key for the name and icon. The bundled NSIS template
//! writes the shortcut mark when it creates the shortcut, but it skips that on
//! an update or a silent install and never repairs an existing one, so an
//! upgraded Rusty Muse can be missing it. When the lookup fails
//! CreateToastNotifierWithId returns 0x80070490 and no toast appears, which is
//! what SAM_11 saw: "notification shown" in the log and nothing on screen.
//! Every step here fails soft and logs what it found, so the next attempt says
//! which part is missing.
//!
//! The id is the Tauri identifier, the same value the installer stamps on the
//! shortcut as BUNDLEID, so the two cannot drift apart.

use std::path::{Path, PathBuf};

use tauri::AppHandle;
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

pub const DISPLAY_NAME: &str = "Rusty Muse";

/// Called once at startup, before any toast can be attempted.
pub fn install(app: &AppHandle) {
    let app_id = app.config().identifier.clone();
    match set_process_app_id(&app_id) {
        Ok(()) => log::info!("app identity: process app id set to {app_id}"),
        Err(error) => log::warn!("app identity: could not set the process app id: {error}"),
    }
    register_identity(&app_id);
    report_shortcut();
}

fn set_process_app_id(app_id: &str) -> windows::core::Result<()> {
    let wide: Vec<u16> = app_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr())) }
}

fn register_identity(app_id: &str) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = match hkcu.create_subkey(identity_key(app_id)) {
        Ok((key, _)) => key,
        Err(error) => {
            log::warn!(
                "app identity: could not write HKCU\\{}: {error}",
                identity_key(app_id)
            );
            return;
        }
    };
    if let Err(error) = key.set_value("DisplayName", &DISPLAY_NAME.to_string()) {
        log::warn!("app identity: could not set DisplayName: {error}");
    }
    match std::env::current_exe() {
        Ok(exe) => {
            if let Err(error) = key.set_value("IconUri", &exe.to_string_lossy().to_string()) {
                log::warn!("app identity: could not set IconUri: {error}");
            }
        }
        Err(error) => log::warn!("app identity: could not resolve the exe path: {error}"),
    }
    log::info!(
        "app identity: HKCU\\{} registered as {DISPLAY_NAME}",
        identity_key(app_id)
    );
}

fn report_shortcut() {
    let Some(app_data) = std::env::var_os("APPDATA").map(PathBuf::from) else {
        log::warn!("app identity: APPDATA is not set, the Start Menu shortcut cannot be checked");
        return;
    };
    let [nested, flat] = candidate_paths(&app_data);
    if nested.exists() {
        log::info!(
            "app identity: Start Menu shortcut found at {}",
            nested.display()
        );
    } else if flat.exists() {
        log::info!(
            "app identity: Start Menu shortcut found at {}",
            flat.display()
        );
    } else {
        log::warn!(
            "app identity: no Start Menu shortcut at {} or {}; Windows may drop every toast, the download dialog still reports",
            nested.display(),
            flat.display()
        );
    }
}

pub fn identity_key(app_id: &str) -> String {
    format!(r"Software\Classes\AppUserModelId\{app_id}")
}

/// Both layouts the bundled installer has used for the Start Menu shortcut.
pub fn candidate_paths(app_data: &Path) -> [PathBuf; 2] {
    let programs = app_data.join(r"Microsoft\Windows\Start Menu\Programs");
    [
        programs.join(DISPLAY_NAME).join("Rusty Muse.lnk"),
        programs.join("Rusty Muse.lnk"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_key_names_the_app() {
        assert_eq!(
            identity_key("com.samer.musewrapper"),
            r"Software\Classes\AppUserModelId\com.samer.musewrapper"
        );
    }

    #[test]
    fn the_shortcut_is_looked_for_in_both_installer_layouts() {
        let root = Path::new(r"C:\Users\sam\AppData\Roaming");
        let [nested, flat] = candidate_paths(root);
        assert_eq!(
            nested,
            root.join(r"Microsoft\Windows\Start Menu\Programs\Rusty Muse\Rusty Muse.lnk")
        );
        assert_eq!(
            flat,
            root.join(r"Microsoft\Windows\Start Menu\Programs\Rusty Muse.lnk")
        );
    }

    #[test]
    fn the_identity_key_follows_the_tauri_identifier() {
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))
            .expect("tauri.conf.json parses");
        let identifier = config["identifier"].as_str().expect("an identifier");
        assert_eq!(
            identity_key(identifier),
            format!(r"Software\Classes\AppUserModelId\{identifier}")
        );
    }
}
