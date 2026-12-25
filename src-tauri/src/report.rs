//! The "Save log for support" action: the rotating log files go into one zip
//! next to the app data, and the folder is opened so the file can be attached
//! to a message. Log lines are redacted by the logger before they reach disk,
//! so nothing user specific leaves the machine unasked.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager};

use crate::logging;

/// One log file is at most `logging::MAX_LOG_BYTES`; the guard is a second belt.
const MAX_ENTRY_BYTES: u64 = 2 * 1024 * 1024;

pub fn save_support_log(app: &AppHandle) {
    match write_archive(app) {
        Ok(path) => {
            log::info!("support log written to {}", path.display());
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "muse-support.zip".to_string());
            let folder = path
                .parent()
                .map(|parent| parent.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Some(folder) = (!folder.is_empty()).then_some(folder) {
                let _ = tauri_plugin_opener::OpenerExt::opener(app).open_path(folder, None::<&str>);
            }
            // The issue form is prefilled with the version and the file name, so
            // the report arrives with enough context to act on.
            let url = issue_url(env!("CARGO_PKG_VERSION"), &name);
            if let Err(error) =
                tauri_plugin_opener::OpenerExt::opener(app).open_url(url, None::<&str>)
            {
                log::warn!("could not open the issue form: {error}");
            }
            crate::notify::toast(
                app,
                "Rusty Muse support log",
                "The log is saved in the Rusty Muse data folder, under support. Attach it to the report.",
            );
        }
        Err(error) => {
            log::warn!("could not write the support log: {error}");
            crate::notify::toast(app, "Rusty Muse support log", &error);
        }
    }
}

/// The new issue form, prefilled with the version and the archive name. The log
/// itself is never uploaded: the reporter attaches it by hand.
pub fn issue_url(version: &str, log_name: &str) -> String {
    #[cfg(windows)]
    let body = format!(
        "## What happened\n\nOne or two sentences about what went wrong.\n\n\
         ## Versions\n\n- Rusty Muse: {version}\n- OS: Windows (please fill in version)\n\n\
         ## Log\n\nAttached: {log_name}\n\n\
         The log is redacted before it is written: URL query strings and fragments are removed, emails and anything that looks like a long secret are masked, and user names in profile paths become `<user>`. Rusty Muse logs origins rather than full addresses, so a page address is not in its own lines; a page error quoted by WebView2, or the path of a download you started, can still contain one."
    );
    #[cfg(target_os = "linux")]
    let body = format!(
        "## What happened\n\nOne or two sentences about what went wrong.\n\n\
         ## Versions\n\n- Rusty Muse: {version}\n- OS: Linux (distro, desktop environment, X11 or Wayland)\n\n\
         ## Log\n\nAttached: {log_name}\n\n\
         The log is redacted before it is written: URL query strings and fragments are removed, emails and anything that looks like a long secret are masked, and `/home/<user>` paths are redacted to `/home/<user>`. Rusty Muse logs origins rather than full addresses, so a page address is not in its own lines; a page error quoted by WebKitGTK, or the path of a download you started, can still contain one."
    );
    format!(
        "https://github.com/sameraskar/rusty-muse/issues/new?title={}&body={}",
        encode(&format!("Rusty Muse {version} report")),
        encode(&body)
    )
}

/// Percent encoding for a query value. Everything outside the unreserved set is
/// escaped, so a log name with a space or a version with a plus sign is safe.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn write_archive(app: &AppHandle) -> Result<PathBuf, String> {
    let logs =
        logging::log_directory().ok_or_else(|| "the log folder is not ready yet".to_string())?;
    let folder = app
        .path()
        .app_local_data_dir()
        .map_err(|error| format!("could not find the data folder: {error}"))?
        .join("support");
    fs::create_dir_all(&folder).map_err(|error| format!("could not make the folder: {error}"))?;

    let entries = collect_entries(&logs);
    if entries.is_empty() {
        return Err("there are no log files to save yet".to_string());
    }
    let archive = build_zip(&entries);
    let path = folder.join(format!("muse-support-{}.zip", stamp()));
    fs::write(&path, archive).map_err(|error| format!("could not write the zip: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

fn collect_entries(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("muse.") && name.ends_with(".log"))
            })
            .collect(),
        Err(error) => {
            log::warn!("could not read the log folder: {error}");
            return Vec::new();
        }
    };
    files.sort();

    let mut entries = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "muse.log".to_string());
        match fs::read(&path) {
            Ok(bytes) => {
                let limit = bytes.len().min(MAX_ENTRY_BYTES as usize);
                entries.push((name, bytes[..limit].to_vec()));
            }
            Err(error) => log::warn!("could not read {name}: {error}"),
        }
    }
    entries
}

fn stamp() -> String {
    logging::now_iso()
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect()
}

/// A zip with stored (uncompressed) entries. Log text compresses well but the
/// archive is small either way, and a stored zip needs no dependency.
pub fn build_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (dos_time, dos_date) = dos_stamp(SystemTime::now());
    let mut body: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    let mut count: u16 = 0;

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let offset = body.len() as u32;

        body.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        body.extend_from_slice(&20u16.to_le_bytes());
        body.extend_from_slice(&0x0800u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&dos_time.to_le_bytes());
        body.extend_from_slice(&dos_date.to_le_bytes());
        body.extend_from_slice(&crc.to_le_bytes());
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(name_bytes);
        body.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&dos_time.to_le_bytes());
        central.extend_from_slice(&dos_date.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);

        count += 1;
    }

    let central_offset = body.len() as u32;
    let central_len = central.len() as u32;
    body.extend_from_slice(&central);
    body.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&count.to_le_bytes());
    body.extend_from_slice(&count.to_le_bytes());
    body.extend_from_slice(&central_len.to_le_bytes());
    body.extend_from_slice(&central_offset.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn dos_stamp(time: SystemTime) -> (u16, u16) {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let days = seconds / 86_400;
    let time_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    let hour = time_of_day / 3_600;
    let minute = (time_of_day % 3_600) / 60;
    let second = time_of_day % 60;
    let time = ((hour as u16) << 11) | ((minute as u16) << 5) | (second as u16 / 2);
    let date = (((year - 1980).clamp(0, 127) as u16) << 9) | ((month as u16) << 5) | (day as u16);
    (time, date)
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_form_is_prefilled_and_percent_encoded() {
        let url = issue_url("1.1.0", "muse-support-20261212T101500Z.zip");
        assert!(url.starts_with("https://github.com/sameraskar/rusty-muse/issues/new?title="));
        assert!(!url.contains(' '), "a query value cannot carry a raw space");
        assert!(url.contains("body="));
        assert!(url.contains("Rusty%20Muse%3A%201.1.0"));
        assert!(url.contains("muse-support-20261212T101500Z.zip"));
    }

    #[test]
    fn crc32_matches_the_known_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn archive_has_a_local_header_per_entry_and_one_end_record() {
        let entries = vec![
            ("muse.log".to_string(), b"line one\n".to_vec()),
            ("muse.log.1".to_string(), b"line two\n".to_vec()),
        ];
        let zip = build_zip(&entries);
        assert_eq!(&zip[0..4], &[0x50, 0x4b, 0x03, 0x04]);
        let local = zip
            .windows(4)
            .filter(|window| *window == [0x50, 0x4b, 0x03, 0x04])
            .count();
        let central = zip
            .windows(4)
            .filter(|window| *window == [0x50, 0x4b, 0x01, 0x02])
            .count();
        let end = zip
            .windows(4)
            .filter(|window| *window == [0x50, 0x4b, 0x05, 0x06])
            .count();
        assert_eq!(local, 2);
        assert_eq!(central, 2);
        assert_eq!(end, 1);
        assert!(zip.windows(8).any(|window| window == b"muse.log"));
    }

    #[test]
    fn archive_names_and_sizes_are_written_into_the_header() {
        let data = b"hello".to_vec();
        let zip = build_zip(&[("a.log".to_string(), data.clone())]);
        let name_len = u16::from_le_bytes([zip[26], zip[27]]) as usize;
        let size = u32::from_le_bytes([zip[18], zip[19], zip[20], zip[21]]);
        assert_eq!(name_len, 5);
        assert_eq!(size as usize, data.len());
    }

    #[test]
    fn collect_entries_excludes_audit_logs() {
        let dir = std::env::temp_dir().join(format!("muse-report-f09-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        fs::write(dir.join("muse.log"), "app").expect("muse.log");
        fs::write(dir.join("muse.1.log"), "app1").expect("muse.1.log");
        fs::write(dir.join("audit.log"), "audit").expect("audit.log");
        fs::write(dir.join("audit.1.log"), "audit1").expect("audit.1.log");

        let names: Vec<String> = collect_entries(&dir)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(names, vec!["muse.1.log", "muse.log"]);
    }
}
