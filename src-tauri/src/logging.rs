use log::{LevelFilter, Log, Metadata, Record};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOGGER: OnceLock<&'static FileLogger> = OnceLock::new();

pub const MAX_LOG_BYTES: u64 = 1_000_000;
/// muse.log plus muse.1.log through muse.4.log.
pub const MAX_LOG_FILES: usize = 5;
const LOG_NAME: &str = "muse.log";

struct Sink {
    dir: PathBuf,
    file: Option<File>,
    written: u64,
}

struct FileLogger {
    sink: Mutex<Sink>,
}

fn open_sink(dir: &Path) -> Sink {
    let path = dir.join(LOG_NAME);
    let written = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&path).ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Sink {
        dir: dir.to_path_buf(),
        file,
        written,
    }
}

impl FileLogger {
    fn rotate(&self, sink: &mut Sink) {
        sink.file = None;
        rotate_files(&sink.dir);
        *sink = open_sink(&sink.dir);
    }
}

fn archive_name(index: usize) -> String {
    format!("muse.{index}.log")
}

/// Rename steps, oldest first. `muse.log` becomes `muse.1.log` down to
/// `muse.{MAX_LOG_FILES - 1}.log`, and the oldest archive is dropped first so
/// exactly `MAX_LOG_FILES` files survive.
pub fn rotation_plan(dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    (1..MAX_LOG_FILES)
        .rev()
        .map(|index| {
            let from = if index == 1 {
                dir.join(LOG_NAME)
            } else {
                dir.join(archive_name(index - 1))
            };
            (from, dir.join(archive_name(index)))
        })
        .collect()
}

fn rotate_files(dir: &Path) {
    let _ = fs::remove_file(dir.join(archive_name(MAX_LOG_FILES - 1)));
    for (from, to) in rotation_plan(dir) {
        let _ = fs::rename(from, to);
    }
    let fresh = dir.join(LOG_NAME);
    let _ = File::create(&fresh);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&fresh, fs::Permissions::from_mode(0o600));
    }
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "{} {:<5} {}\n",
            now_utc(),
            record.level().as_str(),
            redact(&record.args().to_string())
        );
        let mut sink = self.sink.lock().expect("log lock");
        if sink.written + line.len() as u64 > MAX_LOG_BYTES {
            self.rotate(&mut sink);
        }
        if let Some(file) = sink.file.as_mut() {
            if file.write_all(line.as_bytes()).is_ok() {
                sink.written += line.len() as u64;
            }
        }
    }

    fn flush(&self) {
        let mut sink = self.sink.lock().expect("log lock");
        if let Some(file) = sink.file.as_mut() {
            let _ = file.flush();
        }
    }
}

/// Installs the one process wide logger. Called once, from main, before any
/// plugin or setup code runs. A second call re-points the sink at the given
/// directory, which setup uses to move from the fallback location to the real
/// per-user one; earlier lines stay where they were written.
pub fn init(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    if let Some(logger) = LOGGER.get() {
        // A second call moves the sink: main logs to a fallback directory until
        // setup knows the per-user one.
        let mut sink = logger.sink.lock().expect("log lock");
        *sink = open_sink(dir);
        return;
    }
    let logger: &'static FileLogger = Box::leak(Box::new(FileLogger {
        sink: Mutex::new(open_sink(dir)),
    }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Info);
        let _ = LOGGER.set(logger);
    }
}

/// Where the rotating log files live, for the Send log report.
pub fn log_directory() -> Option<PathBuf> {
    LOGGER
        .get()
        .and_then(|logger| logger.sink.lock().ok().map(|sink| sink.dir.clone()))
}

/// A log directory usable before Tauri's paths are up. It is the same per-user
/// folder setup uses, computed from `LOCALAPPDATA` and the bundle identifier, so
/// lines written before setup and lines written after it land in one file.
/// Linux uses the XDG config directory, which is where setup puts config.json
/// too (app_config_dir).
pub fn default_log_dir() -> PathBuf {
    #[cfg(windows)]
    {
        match std::env::var_os("LOCALAPPDATA") {
            Some(base) => PathBuf::from(base)
                .join("com.samer.musewrapper")
                .join("logs"),
            None => std::env::temp_dir().join("muse-logs"),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            });
        match base {
            Some(base) => base.join("com.samer.musewrapper").join("logs"),
            None => std::env::temp_dir().join("muse-logs"),
        }
    }
}

/// The current UTC time as "YYYY-MM-DD HH:MM:SSZ", same shape as log lines.
pub fn now_iso() -> String {
    now_utc()
}

/// A panic must leave a trace in the same rotating log the user can send in.
/// The hook runs before the default handler prints, so the message and the
/// source location are both captured.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let message = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_string()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "non string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|site| format!("{}:{}:{}", site.file(), site.line(), site.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        log::error!("panic at {location}: {message}");
    }));
}

fn now_utc() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    timestamp_utc(seconds)
}

fn timestamp_utc(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Masks what should never leave the machine in a support log: emails, long
/// tokens, URL query strings, URL fragments and user names inside profile or
/// home paths (including Windows user names containing spaces and Linux `/home`).
pub fn redact(text: &str) -> String {
    let pre_masked = mask_home_paths(text);
    let mut out = String::with_capacity(pre_masked.len());
    for word in pre_masked.split_inclusive(char::is_whitespace) {
        let (body, tail) = match word.char_indices().find(|(_, c)| c.is_whitespace()) {
            Some((index, _)) => (&word[..index], &word[index..]),
            None => (word, ""),
        };
        out.push_str(&redact_word(body));
        out.push_str(tail);
    }
    out
}

/// P10, 1.1.5: any URL in any log line, a third-party crate's included, keeps
/// only its scheme and host. A chat, video path or fragment never reaches
/// `muse.log`.
fn mask_url_path(word: &str) -> String {
    let Some(scheme_end) = word.find("://") else {
        return word.to_string();
    };
    let host_start = scheme_end + 3;
    let rest = &word[host_start..];
    match rest.find('/') {
        Some(slash) => {
            let after = &rest[slash + 1..];
            let mut masked = String::from(&word[..host_start + slash]);
            if after.is_empty() {
                masked.push('/');
            } else if after.starts_with('?') {
                masked.push('/');
                masked.push_str(after);
            } else if after.starts_with('#') {
                masked.push_str("/#[redacted]");
            } else {
                masked.push_str("/[path]");
                if let Some(question) = after.find('?') {
                    masked.push_str(&after[question..]);
                } else if let Some(hash) = after.find('#') {
                    masked.push('#');
                    masked.push_str(&after[hash + 1..]);
                }
            }
            masked
        }
        None => match rest.find('#') {
            Some(hash) => {
                let mut masked = String::from(&word[..host_start + hash]);
                masked.push_str("#[redacted]");
                masked
            }
            None => word.to_string(),
        },
    }
}

fn redact_word(word: &str) -> String {
    if word.is_empty() {
        return String::new();
    }
    let is_url = word.contains("://");
    let mut cleaned = mask_profile(word);
    cleaned = mask_query(&cleaned);
    cleaned = mask_fragment(&cleaned);
    cleaned = mask_url_path(&cleaned);
    if looks_like_email(&cleaned) {
        return "[redacted]".to_string();
    }
    if !is_url && looks_like_secret(&cleaned) {
        return "[redacted]".to_string();
    }
    cleaned
}

fn mask_fragment(word: &str) -> String {
    if let Some(hash) = word.find('#') {
        if word[..hash].contains("://") && !word[hash + 1..].starts_with("[redacted]") {
            let mut masked = String::from(&word[..hash]);
            masked.push_str("#[redacted]");
            return masked;
        }
    }
    word.to_string()
}

/// Masks user names inside `Users\<name>\...`, `Users/<name>/...` and
/// `/home/<name>/...` before whitespace splitting, so Windows user names with
/// spaces and Linux home paths are redacted completely.
fn mask_home_paths(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let is_windows_users = starts_with_ignore_ascii_case(&text[i..], "users\\")
            || starts_with_ignore_ascii_case(&text[i..], "users/");
        let matched_len = if is_windows_users {
            let boundary_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if boundary_ok {
                Some(6)
            } else {
                None
            }
        } else if text[i..].starts_with("/home/") {
            Some(6)
        } else {
            None
        };

        if let Some(marker_len) = matched_len {
            out.push_str(&text[i..i + marker_len]);
            let start = i + marker_len;
            let rest = &text[start..];
            // Prefer the next path separator on the same line when there is no
            // obvious delimiter before it, so spaced Windows names are masked.
            let next_sep = rest.find(['\\', '/']);
            let end_rel = match next_sep {
                Some(sep)
                    if !rest[..sep]
                        .chars()
                        .any(|c| matches!(c, '\r' | '\n' | '"' | '\'' | ':' | ',' | ';')) =>
                {
                    sep
                }
                _ if is_windows_users => {
                    let raw_end = rest
                        .find(|c: char| {
                            matches!(
                                c,
                                '\\' | '/' | '\r' | '\n' | '"' | '\'' | ':' | ',' | ';'
                            ) || matches!(c, ')' | ']' | '}' | '=' | '\t')
                        })
                        .unwrap_or(rest.len());
                    let double_space = rest[..raw_end].find("  ").unwrap_or(raw_end);
                    rest[..double_space].trim_end_matches(' ').len()
                }
                _ => rest
                    .find(|c: char| {
                        c.is_whitespace() || matches!(c, '\\' | '/' | '"' | '\'' | ',' | ';')
                    })
                    .unwrap_or(rest.len()),
            };
            if end_rel > 0 {
                let candidate = &rest[..end_rel];
                if candidate == "<user>" {
                    out.push_str(candidate);
                } else {
                    out.push_str("<user>");
                }
                i = start + end_rel;
                continue;
            }
            i = start;
            continue;
        }

        let ch = text[i..].chars().next().expect("valid utf-8 char");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack.len() >= needle.len()
        && haystack.as_bytes()[..needle.len()].eq_ignore_ascii_case(needle.as_bytes())
}

fn mask_profile(word: &str) -> String {
    mask_home_paths(word)
}

fn mask_query(word: &str) -> String {
    if let Some(question) = word.find('?') {
        if word[..question].contains("://") {
            let mut masked = String::from(&word[..question]);
            masked.push_str("?[redacted]");
            return masked;
        }
    }
    word.to_string()
}

fn looks_like_email(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '@' && c != '.');
    match trimmed.split_once('@') {
        Some((user, host)) => {
            !user.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
        }
        None => false,
    }
}

fn looks_like_secret(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
    trimmed.len() >= 24
        && trimmed.chars().any(|c| c.is_ascii_digit())
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
}

/// Howard Hinnant's days to civil date conversion.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_readable_utc() {
        assert_eq!(timestamp_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(timestamp_utc(1_767_225_600), "2026-01-01 00:00:00Z");
    }

    #[test]
    fn redaction_masks_tokens_emails_and_user_paths() {
        let line = "blocked https://muse.ai/auth?token=abc123def456ghi789 \
                    from C:\\Users\\samer\\AppData\\Muse contact samer@example.com \
                    key ghp_0123456789abcdefghijklmnop";
        let clean = redact(line);
        assert!(!clean.contains("abc123def456ghi789"));
        assert!(!clean.contains("samer@example.com"));
        assert!(!clean.contains("ghp_0123456789abcdefghijklmnop"));
        assert!(clean.contains("C:\\Users\\<user>\\AppData"));
        assert!(clean.contains("https://muse.ai/[path]?[redacted]"));
        assert!(!clean.contains("/auth"));
    }

    #[test]
    fn redaction_keeps_ordinary_log_text_readable() {
        let line = "could not close the window: the window is busy";
        assert_eq!(redact(line), line);
        assert_eq!(
            redact("open https://muse.ai/library"),
            "open https://muse.ai/[path]"
        );
        assert_eq!(redact("open https://muse.ai/"), "open https://muse.ai/");
        assert_eq!(redact("open https://muse.ai"), "open https://muse.ai");
    }

    #[test]
    fn redaction_masks_linux_home_and_spaced_windows_user_names() {
        let linux_line = "profile at /home/alice/.config/com.samer.musewrapper/logs/muse.log";
        let clean_linux = redact(linux_line);
        assert!(!clean_linux.contains("alice"), "got: {clean_linux}");
        assert!(clean_linux.contains("/home/<user>/.config/"));

        let win_line = "profile at C:\\Users\\Jane Doe\\AppData\\Local\\com.samer.musewrapper\\log";
        let clean_win = redact(win_line);
        assert!(!clean_win.contains("Jane"), "got: {clean_win}");
        assert!(!clean_win.contains("Doe"), "got: {clean_win}");
        assert!(clean_win.contains("C:\\Users\\<user>\\AppData\\Local"));

        let root_home = "home=/home/bob";
        assert_eq!(redact(root_home), "home=/home/<user>");
    }

    #[test]
    fn redaction_masks_fragments_and_preserves_digit_hosts() {
        assert_eq!(
            redact("open https://muse.ai#secret-fragment-12345"),
            "open https://muse.ai#[redacted]"
        );
        assert_eq!(
            redact("open https://muse.ai/chat#secret-fragment"),
            "open https://muse.ai/[path]#[redacted]"
        );
        assert_eq!(
            redact("origin https://127.0.0.1:8080/api/v1"),
            "origin https://127.0.0.1:8080/[path]"
        );
    }

    #[test]
    fn rotation_plan_fills_every_archive_slot() {
        let dir = std::path::Path::new("C:/logs");
        let plan = rotation_plan(dir);
        assert_eq!(plan.len(), MAX_LOG_FILES - 1);
        assert_eq!(
            plan.first().expect("oldest step").1,
            dir.join("muse.4.log"),
            "the oldest archive must be filled, not thrown away"
        );
        assert_eq!(
            plan.last().expect("newest step"),
            &(dir.join("muse.log"), dir.join("muse.1.log"))
        );
    }

    #[test]
    fn rotation_keeps_exactly_the_documented_file_count() {
        let dir = std::env::temp_dir().join("muse-log-rotation-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        for index in 1..MAX_LOG_FILES {
            fs::write(dir.join(archive_name(index)), format!("archive {index}"))
                .expect("write archive");
        }
        fs::write(dir.join(LOG_NAME), "current").expect("write current log");

        rotate_files(&dir);

        assert_eq!(
            fs::read_to_string(dir.join("muse.1.log")).expect("read muse.1.log"),
            "current"
        );
        assert_eq!(
            fs::read_to_string(dir.join("muse.4.log")).expect("read muse.4.log"),
            "archive 3",
            "the previous muse.3.log must become muse.4.log"
        );
        assert_eq!(
            fs::read_to_string(dir.join(LOG_NAME)).expect("read the fresh log"),
            "",
            "rotation starts a fresh, empty muse.log"
        );
        let files = fs::read_dir(&dir)
            .expect("list dir")
            .filter_map(|entry| entry.ok())
            .count();
        assert_eq!(files, MAX_LOG_FILES);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redaction_masks_spaced_windows_user_without_trailing_slash() {
        assert_eq!(redact(r"C:\Users\Jane Doe"), r"C:\Users\<user>");
        assert_eq!(
            redact(r#"path="C:\Users\Jane Doe" done"#),
            r#"path="C:\Users\<user>" done"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn log_file_created_with_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("muse-log-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let _sink = open_sink(&dir);
        let mode = fs::metadata(dir.join(LOG_NAME))
            .expect("log metadata")
            .permissions()
            .mode()
            & 0o777;
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, 0o600, "muse.log must be 0600, got {mode:o}");
    }
}
