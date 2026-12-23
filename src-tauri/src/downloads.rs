use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use tauri::Url;

/// "clip.mp4" exists, so the next one becomes "clip (1).mp4". Nothing is ever
/// silently overwritten. The live path uses `live_target`, which also reserves
/// names that are not on disk yet.
#[cfg(test)]
pub fn unique_path(dir: &Path, file_name: &str) -> PathBuf {
    next_free(dir, file_name, |candidate| candidate.exists())
}

/// Name for `counter`: 0 keeps the plain name, 1 makes "clip (1).mp4".
fn numbered(dir: &Path, file_name: &str, counter: u32) -> PathBuf {
    if counter == 0 {
        return dir.join(file_name);
    }
    let (stem, extension) = split_name(file_name);
    let name = match extension {
        Some(extension) => format!("{stem} ({counter}).{extension}"),
        None => format!("{stem} ({counter})"),
    };
    dir.join(name)
}

/// The first name the caller does not consider taken.
pub fn next_free(dir: &Path, file_name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    (0..10_000u32)
        .map(|counter| numbered(dir, file_name, counter))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| numbered(dir, file_name, 10_000))
}

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Marks a download as running. The threshold destroy checks this before it
/// closes a window whose page owns an unfinished download (B23).
pub fn download_started() {
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
}

/// Clears the mark on every ending, a failure or a cancel included, so a failed
/// download can never keep the window alive forever.
pub fn download_finished() {
    // Saturating, so a finish without a start can never wrap the counter and
    // keep the threshold from ever running again.
    let mut current = IN_FLIGHT.load(Ordering::SeqCst);
    loop {
        let next = current.saturating_sub(1);
        match IN_FLIGHT.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}

pub fn downloads_in_flight() -> bool {
    IN_FLIGHT.load(Ordering::SeqCst) > 0
}

/// Drops every mark when the window that owned the downloads is gone. The page
/// cannot run a completion callback once it is destroyed, so a counter left
/// behind would hold the next destroy forever (N8). The reserved names go with
/// it: nothing can complete a reservation released this way, and a set left
/// behind would climb the copy numbers for the life of the process (N8, 1.1.4).
pub fn window_destroyed() {
    IN_FLIGHT.store(0, Ordering::SeqCst);
    reserved().lock().expect("download reservations").clear();
    #[cfg(target_os = "linux")]
    crate::platform::clear_download_tracking();
}

fn reserved() -> &'static Mutex<HashSet<PathBuf>> {
    static RESERVED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    RESERVED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The live download path. A name is reserved in this process before the file
/// exists, so two download starts can never pick the same target, and a file
/// already on disk is still numbered around.
pub fn live_target(dir: &Path, file_name: &str) -> PathBuf {
    let mut reserved = reserved().lock().expect("download reservations");
    let target = next_free(dir, file_name, |candidate| {
        candidate.exists() || reserved.contains(candidate)
    });
    reserved.insert(target.clone());
    target
}

/// Frees a reserved name when the download ends, cancelled or failed included,
/// so the next download can use it again instead of climbing the numbers for
/// the life of the process.
pub fn release(target: &Path) {
    let mut reserved = reserved().lock().expect("download reservations");
    reserved.remove(target);
}

fn split_name(file_name: &str) -> (&str, Option<&str>) {
    match file_name.rfind('.') {
        Some(index) if index > 0 && index + 1 < file_name.len() => {
            (&file_name[..index], Some(&file_name[index + 1..]))
        }
        _ => (file_name, None),
    }
}

/// The site's own file name, decoded, with any path part stripped.
pub fn file_name_from_url(url: &Url) -> String {
    let raw = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or_default();
    let decoded = percent_decode(raw);
    let cleaned = clean_file_name(&decoded);
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned
    }
}

/// Strips the characters Windows refuses in a file name, drops control
/// characters and Unicode format characters, and trims leading and trailing
/// dots and spaces so a name can never become `.` or `..` or end in a character
/// Explorer hides. Format characters include the bidi overrides that make the
/// name Explorer shows differ from the name on disk (B17).
pub fn clean_file_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|character| {
            !matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            ) && !character.is_control()
                && !is_format_character(*character)
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if is_reserved_device_name(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Unicode general category Cf: zero width, bidi and shaping controls. A file
/// name containing them renders as something other than its bytes.
fn is_format_character(character: char) -> bool {
    matches!(character as u32,
        0x00AD
        | 0x0600..=0x0605
        | 0x061C
        | 0x06DD
        | 0x070F
        | 0x0890..=0x0891
        | 0x08E2
        | 0x180E
        | 0x200B..=0x200F
        | 0x202A..=0x202E
        | 0x2060..=0x2064
        | 0x2066..=0x206F
        | 0xFEFF
        | 0xFFF9..=0xFFFB
        | 0x110BD
        | 0x110CD
        | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A
        | 0xE0001
        | 0xE0020..=0xE007F
    )
}

/// CON, PRN, AUX, NUL, COM1 to COM9 and LPT1 to LPT9 name a device, not a file,
/// with or without an extension, and Windows refuses to create them.
fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let stem = stem.trim_end_matches([' ', '.']).to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = stem.as_bytes();
    if bytes.len() == 4 {
        // `get` returns None when byte 3 is inside a character: a non-ASCII
        // stem is never a device name.
        let family = match stem.get(..3) {
            Some(family) => family,
            None => return false,
        };
        if (family == "COM" || family == "LPT") && (b'1'..=b'9').contains(&bytes[3]) {
            return true;
        }
    }
    false
}

/// The file name inside a `Content-Disposition` header, plain or RFC 5987
/// encoded. `None` when the header carries no name. A parameter without an `=`
/// is skipped, and the encoded `filename*` always wins over a plain
/// `filename`, whatever order the server writes them in. WebView2 hands the
/// header through the download event; WebKitGTK does not, so this is Windows
/// only.
#[cfg(windows)]
pub fn name_from_content_disposition(header: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    let mut encoded: Option<String> = None;

    for part in header.split(';').skip(1) {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_matches('"');
        if key == "filename*" {
            let name = match value.split_once("''") {
                Some((_, encoded)) => percent_decode(encoded),
                None => value.to_string(),
            };
            let cleaned = clean_file_name(&name);
            if !cleaned.is_empty() {
                encoded = Some(cleaned);
            }
        } else if key == "filename" {
            let cleaned = clean_file_name(&percent_decode(value));
            if !cleaned.is_empty() && plain.is_none() {
                plain = Some(cleaned);
            }
        }
    }

    encoded.or(plain)
}

/// The file name WebView2 suggests through `ResultFilePath`, when it carries a
/// real name. The default it falls back to is a bare `download`, which is the
/// same as having no suggestion. WebView2's download event supplies the path,
/// so this is Windows only.
#[cfg(windows)]
pub fn suggested_name(result_path: &str) -> Option<String> {
    let file_name = Path::new(result_path).file_name()?.to_string_lossy();
    let cleaned = clean_file_name(&file_name);
    if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("download") {
        None
    } else {
        Some(cleaned)
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muse-download-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    // The counter and the reservation set are process wide, so the tests that
    // touch them take turns instead of racing each other (M5, 1.1.4).
    static GLOBAL_STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn global_state_lock() -> std::sync::MutexGuard<'static, ()> {
        GLOBAL_STATE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_reserved(path: &Path) -> bool {
        reserved()
            .lock()
            .expect("download reservations")
            .contains(path)
    }

    fn dir_for(name: &str) -> PathBuf {
        temp_dir(name)
    }

    #[test]
    fn free_name_is_used_as_is() {
        let dir = temp_dir("free");
        assert_eq!(unique_path(&dir, "clip.mp4"), dir.join("clip.mp4"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collisions_get_numbered_copies() {
        let dir = temp_dir("collide");
        fs::write(dir.join("clip.mp4"), b"one").expect("write file");
        assert_eq!(unique_path(&dir, "clip.mp4"), dir.join("clip (1).mp4"));

        fs::write(dir.join("clip (1).mp4"), b"two").expect("write file");
        assert_eq!(unique_path(&dir, "clip.mp4"), dir.join("clip (2).mp4"));

        fs::write(dir.join("clip (2).mp4"), b"three").expect("write file");
        assert_eq!(unique_path(&dir, "clip.mp4"), dir.join("clip (3).mp4"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeat_downloads_never_share_a_target() {
        let _guard = global_state_lock();
        let dir = temp_dir("repeat-live");
        let first = live_target(&dir, "download-test.txt");
        let second = live_target(&dir, "download-test.txt");
        let third = live_target(&dir, "download-test.txt");
        assert_ne!(first, second);
        assert_ne!(second, third);
        assert_eq!(second, dir.join("download-test (1).txt"));
        assert_eq!(third, dir.join("download-test (2).txt"));
        release(&first);
        release(&second);
        release(&third);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_free_skips_every_taken_number() {
        let dir = temp_dir("next-free");
        let taken = [dir.join("a.txt"), dir.join("a (1).txt")];
        let target = next_free(&dir, "a.txt", |candidate| {
            taken.contains(&candidate.to_path_buf())
        });
        assert_eq!(target, dir.join("a (2).txt"));
    }

    #[test]
    fn names_without_an_extension_still_get_a_number() {
        let dir = temp_dir("no-extension");
        fs::write(dir.join("recording"), b"one").expect("write file");
        assert_eq!(unique_path(&dir, "recording"), dir.join("recording (1)"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn site_file_names_are_decoded_and_cleaned() {
        let url: Url = "https://muse.ai/files/my%20holiday%20clip.mp4?token=abc"
            .parse()
            .expect("url");
        assert_eq!(file_name_from_url(&url), "my holiday clip.mp4");

        let url: Url = "https://muse.ai/".parse().expect("url");
        assert_eq!(file_name_from_url(&url), "download");

        let url: Url = "https://muse.ai/files/..%2Fwindows%5Csystem32.exe"
            .parse()
            .expect("url");
        assert!(!file_name_from_url(&url).contains('/'));
        assert!(!file_name_from_url(&url).contains('\\'));
    }

    #[cfg(windows)]
    #[test]
    fn content_disposition_names_are_parsed() {
        assert_eq!(
            name_from_content_disposition("attachment; filename=\"clip (3).mp4\""),
            Some("clip (3).mp4".to_string())
        );
        assert_eq!(
            name_from_content_disposition("attachment; filename*=UTF-8''%D9%82%D9%84%D9%85.mp4"),
            Some("قلم.mp4".to_string())
        );
        assert_eq!(
            name_from_content_disposition("attachment; filename=\"../../evil.exe\""),
            Some("evil.exe".to_string())
        );
        assert_eq!(name_from_content_disposition("attachment"), None);
        assert_eq!(name_from_content_disposition(""), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_parameter_without_a_value_does_not_lose_the_name() {
        assert_eq!(
            name_from_content_disposition("attachment; form-data; filename=\"clip.mp4\""),
            Some("clip.mp4".to_string())
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_encoded_name_wins_whatever_the_order() {
        let encoded =
            "attachment; filename*=UTF-8''%D9%82%D9%84%D9%85.mp4; filename=\"fallback.mp4\"";
        assert_eq!(
            name_from_content_disposition(encoded),
            Some("قلم.mp4".to_string())
        );
        let plain_last =
            "attachment; filename*=UTF-8''%D9%82%D9%84%D9%85.mp4; filename=fallback.mp4";
        assert_eq!(
            name_from_content_disposition(plain_last),
            Some("قلم.mp4".to_string())
        );
    }

    #[test]
    fn control_characters_are_dropped_from_the_name() {
        let cleaned = clean_file_name("clip\u{0}name\u{7}.mp4");
        assert_eq!(cleaned, "clipname.mp4");
        assert!(!cleaned.contains('\u{0}'));
    }

    #[test]
    fn bidi_and_zero_width_characters_are_dropped_from_the_name() {
        let cleaned = clean_file_name("clip\u{202E}fdp.exe");
        assert_eq!(cleaned, "clipfdp.exe");
        let isolated = clean_file_name("\u{2066}holiday\u{2069} clip.mp4");
        assert_eq!(isolated, "holiday clip.mp4");
        assert!(!cleaned.chars().any(is_format_character));
    }

    #[test]
    fn reserved_device_names_are_pushed_out_of_the_way() {
        for name in ["CON", "prn", "Aux.txt", "NUL", "com1", "LPT9.mkv"] {
            let cleaned = clean_file_name(name);
            assert!(
                cleaned.starts_with('_'),
                "{name} came back as {cleaned}, which Windows refuses"
            );
        }
        assert_eq!(clean_file_name("COM10.txt"), "COM10.txt");
        assert_eq!(clean_file_name("console.txt"), "console.txt");
        assert_eq!(clean_file_name("complete.mp4"), "complete.mp4");
    }

    #[test]
    fn non_ascii_names_with_a_four_byte_stem_are_kept() {
        // A-08: a stem of four bytes whose third byte is inside a character
        // made the device name check slice through it and panic.
        for name in ["Zoë.pdf", "Noé.txt", "a€.mp4"] {
            assert_eq!(clean_file_name(name), name);
        }
        assert_eq!(clean_file_name("COM1"), "_COM1");
        assert_eq!(clean_file_name("LPT9.txt"), "_LPT9.txt");
        assert_eq!(clean_file_name("CON"), "_CON");
    }

    #[test]
    fn clean_file_name_never_panics_on_arbitrary_unicode() {
        // Feature: beta5-audit-fixes, Property 5: Text helpers never panic on arbitrary Unicode
        // **Validates: Requirements 5.1**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let raw = rng.any_string(12);
            let cleaned = clean_file_name(&raw);
            assert!(!cleaned.chars().any(char::is_control));
        });
    }

    #[test]
    fn a_released_reservation_is_reused_by_the_next_download() {
        // M5: the old version compared global counts, so a test running in
        // parallel could take a reservation between the snapshot and the
        // assertion. This asserts on membership, which no other test can move.
        let _guard = global_state_lock();
        let first = live_target(&dir_for("release"), "cancel-me.txt");
        let second = live_target(&dir_for("release"), "cancel-me.txt");
        assert_ne!(first, second);
        assert!(is_reserved(&first) && is_reserved(&second));

        release(&first);
        assert!(!is_reserved(&first), "the released name is free again");
        assert!(is_reserved(&second), "the other reservation is untouched");
        let reused = live_target(&dir_for("release"), "cancel-me.txt");
        assert_eq!(reused, first, "the released name should be free again");

        release(&first);
        release(&second);
        release(&reused);
        assert!(!is_reserved(&reused));
    }

    #[cfg(windows)]
    #[test]
    fn suggested_names_are_taken_from_the_path_tail() {
        assert_eq!(
            suggested_name(r"C:\Users\samer\Downloads\holiday clip.mp4"),
            Some("holiday clip.mp4".to_string())
        );
        assert_eq!(suggested_name(""), None);
        assert_eq!(suggested_name(r"C:\Users\samer\Downloads\download"), None);
        assert_eq!(suggested_name(r"C:\Users\samer\Downloads\DOWNLOAD"), None);
        assert_eq!(
            suggested_name("traversal/..\\evil:name.exe"),
            Some("evilname.exe".to_string())
        );
    }

    #[test]
    fn the_download_counter_holds_a_destroy_until_every_download_ends() {
        let _guard = global_state_lock();
        assert!(!downloads_in_flight());
        download_started();
        download_started();
        assert!(downloads_in_flight());
        download_finished();
        assert!(downloads_in_flight(), "one download is still running");
        download_finished();
        assert!(!downloads_in_flight());
        download_finished();
        assert!(
            !downloads_in_flight(),
            "a finish without a start must not wrap the counter"
        );
        download_started();
        assert!(downloads_in_flight());
        window_destroyed();
        assert!(
            !downloads_in_flight(),
            "a destroyed window drops every mark"
        );
    }

    #[test]
    fn a_destroyed_window_lets_go_of_its_reserved_names() {
        let _guard = global_state_lock();
        let dir = temp_dir("destroyed-reservations");
        let first = live_target(&dir, "lost.txt");
        let second = live_target(&dir, "lost.txt");
        assert!(is_reserved(&first) && is_reserved(&second));
        window_destroyed();
        assert!(
            !is_reserved(&first) && !is_reserved(&second),
            "the page that owns them is gone, nothing can complete them (N8)"
        );
        let next = live_target(&dir, "lost.txt");
        assert_eq!(
            next, first,
            "the numbering restarts instead of climbing forever"
        );
        release(&next);
        let _ = fs::remove_dir_all(&dir);
    }
}
