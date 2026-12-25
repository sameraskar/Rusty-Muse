//! Append-only local audit log for file access and computer use actions.
//!
//! Entries record UTC timestamp, subsystem, action, decision, target label and
//! a short safe reason. File contents, typed text, screenshots and bearer
//! tokens are never written here.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::logging;

pub const AUDIT_LOG_NAME: &str = "audit.log";
const AUDIT_ARCHIVE_NAME: &str = "audit.1.log";
const MAX_AUDIT_BYTES: u64 = 2_000_000;

static AUDIT_LOCK: Mutex<()> = Mutex::new(());

fn clean_field(value: &str) -> String {
    let stripped: String = value
        .chars()
        .map(|ch| {
            if ch.is_control() || ch == '\r' || ch == '\n' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    logging::redact(stripped.trim())
}

/// Formats one structured audit log line with newline stripping and redaction.
pub fn format_entry(
    timestamp: &str,
    subsystem: &str,
    action: &str,
    decision: &str,
    target: &str,
    detail: &str,
) -> String {
    format!(
        "{} subsystem={} action={} decision={} target=\"{}\" detail=\"{}\"\n",
        timestamp,
        clean_field(subsystem),
        clean_field(action),
        clean_field(decision),
        clean_field(target).replace('"', "'"),
        clean_field(detail).replace('"', "'"),
    )
}

fn audit_path() -> Option<PathBuf> {
    logging::log_directory().map(|dir| dir.join(AUDIT_LOG_NAME))
}

fn rotate_if_needed(path: &Path) {
    let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if len < MAX_AUDIT_BYTES {
        return;
    }
    if let Some(dir) = path.parent() {
        let archive = dir.join(AUDIT_ARCHIVE_NAME);
        let _ = fs::remove_file(&archive);
        let _ = fs::rename(path, archive);
    }
}

fn write_line_to(path: &Path, line: &str) {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(path) {
        let _ = file.write_all(line.as_bytes());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

/// Appends one sanitized audit record to `audit.log`.
pub fn record(subsystem: &str, action: &str, decision: &str, target: &str, detail: &str) {
    let Some(path) = audit_path() else {
        return;
    };
    let line = format_entry(
        &logging::now_iso(),
        subsystem,
        action,
        decision,
        target,
        detail,
    );
    let _guard = AUDIT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    rotate_if_needed(&path);
    write_line_to(&path, &line);
}

/// Reads the newest `max_lines` entries from `audit.log`, oldest first.
pub fn read_recent(max_lines: usize) -> Vec<String> {
    let Some(path) = audit_path() else {
        return Vec::new();
    };
    read_recent_from(&path, max_lines)
}

fn read_recent_from(path: &Path, max_lines: usize) -> Vec<String> {
    let limit = max_lines.clamp(1, 500);
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<String> = contents.lines().map(ToString::to_string).collect();
    let skip = lines.len().saturating_sub(limit);
    lines.into_iter().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_entry_strips_newlines_and_redacts_home_paths() {
        let line = format_entry(
            "2026-12-22 12:00:00Z",
            "file_access",
            "read",
            "allowed",
            "/home/alice/notes/a.txt",
            "ok\ninjected=true",
        );
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        assert!(!line.contains("alice"));
        assert!(line.contains("/home/<user>/notes/a.txt"));
        assert!(line.contains("ok injected=true"));
    }

    #[test]
    fn read_recent_returns_only_tail_lines() {
        let dir = std::env::temp_dir().join(format!("muse-audit-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(AUDIT_LOG_NAME);
        let mut content = String::new();
        for idx in 0..10 {
            content.push_str(&format!("line {idx}\n"));
        }
        fs::write(&path, content).expect("write audit");
        assert_eq!(
            read_recent_from(&path, 3),
            vec!["line 7", "line 8", "line 9"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn audit_log_created_with_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("muse-audit-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(AUDIT_LOG_NAME);
        write_line_to(&path, "ok\n");
        let mode = fs::metadata(&path)
            .expect("audit metadata")
            .permissions()
            .mode()
            & 0o777;
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, 0o600, "audit.log must be 0600, got {mode:o}");
    }
}
