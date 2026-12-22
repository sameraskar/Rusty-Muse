//! Scoped local file access bridge exposed through the localhost MCP server.
//!
//! Disabled by default. Only explicitly granted folders can be accessed,
//! system and credential paths are denied outright, symlink/junction/reparse
//! escapes and traversal/ADS/UNC/dotfile names are rejected, reads and writes
//! are capped at 1 MB, and writes require explicit native approval (default Deny).

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{self, FileAccessConfig, FileAccessLevel};
use crate::{audit, dialogs};

pub const MAX_FILE_BYTES: usize = 1_048_576;
pub const MAX_DIR_ENTRIES: usize = 500;
pub const RATE_LIMIT_MAX: usize = 30;
pub const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);

struct RateLimiter {
    hits: Vec<Instant>,
}

impl RateLimiter {
    fn new() -> Self {
        Self { hits: Vec::new() }
    }

    fn allow(&mut self, now: Instant, max: usize, window: Duration) -> bool {
        self.hits.retain(|at| {
            now.checked_duration_since(*at)
                .is_some_and(|elapsed| elapsed < window)
        });
        if self.hits.len() >= max {
            return false;
        }
        self.hits.push(now);
        true
    }
}

static FILE_RATE: Mutex<Option<RateLimiter>> = Mutex::new(None);

fn check_rate_limit() -> Result<(), String> {
    let mut slot = FILE_RATE.lock().expect("file rate limiter lock");
    let limiter = slot.get_or_insert_with(RateLimiter::new);
    if limiter.allow(Instant::now(), RATE_LIMIT_MAX, RATE_LIMIT_WINDOW) {
        Ok(())
    } else {
        Err("rate limit exceeded (max 30 file bridge requests per minute)".to_string())
    }
}

/// Checks whether a canonicalized folder may NOT be granted for file access.
pub fn is_denied_grant_path(canonical: &Path, app_dirs: &[PathBuf]) -> Option<&'static str> {
    if canonical.parent().is_none() {
        return Some("filesystem root cannot be granted");
    }
    let normalized = canonical.to_string_lossy().to_ascii_lowercase();
    let slash_norm = normalized.replace('\\', "/");

    for var in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(var) {
            let home_path = PathBuf::from(home);
            if home_path == canonical {
                return Some("home root directory cannot be granted");
            }
            if let Ok(home_canon) = fs::canonicalize(&home_path) {
                if home_canon == canonical {
                    return Some("home root directory cannot be granted");
                }
            }
        }
    }

    for app_dir in app_dirs {
        let cmp = fs::canonicalize(app_dir).unwrap_or_else(|_| app_dir.clone());
        if canonical.starts_with(&cmp) || cmp.starts_with(canonical) {
            return Some("Rusty Muse own config/profile/log directories cannot be granted");
        }
    }

    let exact_or_under_unix = [
        "/etc", "/usr", "/bin", "/sbin", "/var", "/proc", "/sys", "/dev", "/boot", "/root",
    ];
    for prefix in exact_or_under_unix {
        if slash_norm == prefix || slash_norm.starts_with(&format!("{prefix}/")) {
            return Some("system directory cannot be granted");
        }
    }

    let blocked_markers = [
        "/.ssh",
        "/.gnupg",
        "/.aws",
        "/.kube",
        "/.config",
        "/appdata",
        "/localappdata",
        "/google/chrome",
        "/microsoft/edge",
        "/mozilla/firefox",
        "/program files",
        "/program files (x86)",
        "/programdata",
        "/windows",
    ];
    for marker in blocked_markers {
        if slash_norm.ends_with(marker) || slash_norm.contains(&format!("{marker}/")) {
            return Some("sensitive system, credential, or browser directory cannot be granted");
        }
    }

    None
}

/// Rejects NUL bytes, UNC paths, Win32 device prefixes and NTFS Alternate Data Streams.
pub fn has_forbidden_raw_syntax(raw: &str) -> Option<&'static str> {
    if raw.contains('\0') {
        return Some("path contains NUL byte");
    }
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Some("UNC or device path is forbidden");
    }
    let bytes = raw.as_bytes();
    let after_drive = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        &raw[2..]
    } else {
        raw
    };
    if after_drive.contains(':') {
        return Some("colon / alternate data stream is forbidden");
    }
    None
}

/// Strips Windows `\\?\` verbatim prefix from a drive path returned by
/// `fs::canonicalize`, leaving UNC/device paths intact so they stay rejected.
pub fn clean_display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return rest.to_string();
        }
    }
    text.to_string()
}

/// Rejects dotfiles and well-known credential/key filenames inside granted folders.
pub fn is_denied_secret_component(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || matches!(
            lower.as_str(),
            ".git"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".kube"
                | "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
                | "id_dsa"
                | ".netrc"
                | ".npmrc"
        )
        || lower.starts_with("credentials")
        || lower.starts_with("secrets")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
        || lower.ends_with(".kdbx")
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Walks every existing segment from `root` to `target` rejecting any symlink,
/// junction or reparse point.
fn check_no_symlink_components(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if is_denied_secret_component(&text) {
                    return Err(format!("secret or dotfile path is blocked: {text}"));
                }
                current.push(part);
                if let Ok(meta) = fs::symlink_metadata(&current) {
                    if is_symlink_or_reparse(&meta) {
                        return Err("symlink, junction, or reparse point is blocked".to_string());
                    }
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("path traversal component is forbidden".to_string());
            }
        }
    }
    Ok(current)
}

/// Resolves a user-supplied `relative_path` under one of the granted canonical
/// roots, enforcing strict confinement and blocking symlinks/traversal/secrets.
pub fn resolve_scoped_path(
    root_raw: &str,
    relative_raw: &str,
    allowed_roots: &[String],
    allow_missing_leaf: bool,
) -> Result<(PathBuf, PathBuf), String> {
    let cleaned_root = clean_display_path(Path::new(root_raw));
    if let Some(reason) = has_forbidden_raw_syntax(&cleaned_root) {
        return Err(reason.to_string());
    }
    if let Some(reason) = has_forbidden_raw_syntax(relative_raw) {
        return Err(reason.to_string());
    }
    let root_input = Path::new(&cleaned_root);
    let canonical_root =
        fs::canonicalize(root_input).map_err(|_| "granted folder does not exist".to_string())?;

    let is_granted = allowed_roots.iter().any(|entry| {
        fs::canonicalize(entry)
            .map(|granted| granted == canonical_root)
            .unwrap_or(false)
    });
    if !is_granted {
        return Err("requested folder is not in the granted allowlist".to_string());
    }

    let relative = Path::new(relative_raw);
    if relative.is_absolute() {
        return Err("path must be relative to the granted folder".to_string());
    }
    let candidate = check_no_symlink_components(&canonical_root, relative)?;
    let resolved = if candidate.exists() {
        fs::canonicalize(&candidate).map_err(|_| "could not resolve path".to_string())?
    } else if allow_missing_leaf {
        let parent = candidate
            .parent()
            .ok_or_else(|| "invalid parent directory".to_string())?;
        let leaf = candidate
            .file_name()
            .ok_or_else(|| "invalid file name".to_string())?;
        let parent_canon =
            fs::canonicalize(parent).map_err(|_| "parent directory does not exist".to_string())?;
        if !parent_canon.starts_with(&canonical_root) {
            return Err("resolved parent escapes granted folder".to_string());
        }
        parent_canon.join(leaf)
    } else {
        return Err("file or directory does not exist".to_string());
    };

    if !resolved.starts_with(&canonical_root) {
        return Err("resolved path escapes granted folder".to_string());
    }
    Ok((canonical_root, resolved))
}

/// MCP tool descriptors exposed for the current file access level.
pub fn tool_definitions(level: FileAccessLevel) -> Vec<Value> {
    if level == FileAccessLevel::Off {
        return Vec::new();
    }
    let mut tools = vec![
        json!({
            "name": "fs_list_grants",
            "description": "List folders explicitly granted by the user in Rusty Options and the active access level.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "fs_list_dir",
            "description": "List entries inside a granted folder (capped at 500 entries, hides dotfiles and symlinks).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "root": { "type": "string" },
                    "path": { "type": "string", "default": "" }
                },
                "required": ["root"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "fs_read_file",
            "description": "Read a UTF-8 text file inside a granted folder (max 1 MB).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "root": { "type": "string" },
                    "path": { "type": "string" }
                },
                "required": ["root", "path"],
                "additionalProperties": false
            }
        }),
    ];
    if level == FileAccessLevel::ReadWriteAsk {
        tools.push(json!({
            "name": "fs_write_file",
            "description": "Write a UTF-8 text file inside a granted folder (max 1 MB). Always prompts the user natively (default Deny).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "root": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["root", "path", "content"],
                "additionalProperties": false
            }
        }));
    }
    tools
}

pub fn handles_tool(name: &str) -> bool {
    matches!(
        name,
        "fs_list_grants" | "fs_list_dir" | "fs_read_file" | "fs_write_file"
    )
}

/// Re-verifies canonical confinement right before writing so a symlink or
/// directory swap during the approval dialog cannot escape the grant (TOCTOU).
pub fn reverify_write_target(
    root: &str,
    rel: &str,
    allowed_folders: &[String],
    expected_target: &Path,
) -> Result<PathBuf, String> {
    let (_, verified) = resolve_scoped_path(root, rel, allowed_folders, true)?;
    if verified != expected_target {
        return Err("target path changed during approval; write aborted".to_string());
    }
    Ok(verified)
}

pub fn call_tool(name: &str, args: &Value, cfg: &FileAccessConfig) -> Result<Value, String> {
    if cfg.level == FileAccessLevel::Off {
        audit::record("file_access", name, "denied", "", "file access is off");
        return Err("file access is disabled".to_string());
    }
    if let Err(reason) = check_rate_limit() {
        audit::record("file_access", name, "rejected", "", &reason);
        return Err(reason);
    }

    match name {
        "fs_list_grants" => {
            audit::record("file_access", "fs_list_grants", "allowed", "grants", "ok");
            Ok(json!({
                "level": cfg.level,
                "allowed_folders": cfg.allowed_folders,
            }))
        }
        "fs_list_dir" => {
            let root = args
                .get("root")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing root".to_string())?;
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let (_, target) = match resolve_scoped_path(root, rel, &cfg.allowed_folders, false) {
                Ok(pair) => pair,
                Err(error) => {
                    audit::record("file_access", "fs_list_dir", "denied", rel, &error);
                    return Err(error);
                }
            };
            let read_dir = fs::read_dir(&target).map_err(|e| format!("cannot read dir: {e}"))?;
            let mut entries = Vec::new();
            for entry in read_dir.flatten() {
                if entries.len() >= MAX_DIR_ENTRIES {
                    break;
                }
                let file_name = entry.file_name().to_string_lossy().to_string();
                if is_denied_secret_component(&file_name) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if is_symlink_or_reparse(&meta) {
                    continue;
                }
                entries.push(json!({
                    "name": file_name,
                    "is_dir": meta.is_dir(),
                    "size": meta.len(),
                }));
            }
            audit::record(
                "file_access",
                "fs_list_dir",
                "allowed",
                rel,
                &format!("{} entries", entries.len()),
            );
            Ok(json!({ "entries": entries }))
        }
        "fs_read_file" => {
            let root = args
                .get("root")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing root".to_string())?;
            let rel = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing path".to_string())?;
            let (_, target) = match resolve_scoped_path(root, rel, &cfg.allowed_folders, false) {
                Ok(pair) => pair,
                Err(error) => {
                    audit::record("file_access", "fs_read_file", "denied", rel, &error);
                    return Err(error);
                }
            };
            let meta = fs::symlink_metadata(&target).map_err(|e| format!("stat failed: {e}"))?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                audit::record(
                    "file_access",
                    "fs_read_file",
                    "denied",
                    rel,
                    "not regular file",
                );
                return Err("target is not a regular file".to_string());
            }
            if meta.len() as usize > MAX_FILE_BYTES {
                audit::record(
                    "file_access",
                    "fs_read_file",
                    "rejected",
                    rel,
                    "exceeds 1 MB",
                );
                return Err("file exceeds 1 MB read limit".to_string());
            }
            let bytes = fs::read(&target).map_err(|e| format!("read failed: {e}"))?;
            if bytes.contains(&0) {
                audit::record(
                    "file_access",
                    "fs_read_file",
                    "rejected",
                    rel,
                    "binary file",
                );
                return Err("binary files are not returned".to_string());
            }
            let text =
                String::from_utf8(bytes).map_err(|_| "file is not valid UTF-8 text".to_string())?;
            audit::record(
                "file_access",
                "fs_read_file",
                "allowed",
                rel,
                &format!("{} bytes", text.len()),
            );
            Ok(json!({ "path": rel, "content": text }))
        }
        "fs_write_file" => {
            if cfg.level != FileAccessLevel::ReadWriteAsk {
                audit::record(
                    "file_access",
                    "fs_write_file",
                    "denied",
                    "",
                    "read-only mode",
                );
                return Err("write is disabled in read-only mode".to_string());
            }
            let root = args
                .get("root")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing root".to_string())?;
            let rel = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing path".to_string())?;
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing content".to_string())?;
            if content.len() > MAX_FILE_BYTES {
                audit::record(
                    "file_access",
                    "fs_write_file",
                    "rejected",
                    rel,
                    "exceeds 1 MB",
                );
                return Err("content exceeds 1 MB write limit".to_string());
            }
            let (_, target) = match resolve_scoped_path(root, rel, &cfg.allowed_folders, true) {
                Ok(pair) => pair,
                Err(error) => {
                    audit::record("file_access", "fs_write_file", "denied", rel, &error);
                    return Err(error);
                }
            };
            let mode = if target.exists() {
                "overwrite existing file"
            } else {
                "create new file"
            };
            let detail = format!(
                "Path: {}\nAction: {mode}\nSize: {} bytes\n\nApprove this write?",
                target.display(),
                content.len()
            );
            let approved = dialogs::ask_bridge_approval(
                "Rusty Muse file write approval",
                "Allow local file write?",
                &detail,
            );
            if !approved {
                audit::record(
                    "file_access",
                    "fs_write_file",
                    "denied",
                    rel,
                    "user denied approval dialog",
                );
                return Err("user denied file write".to_string());
            }
            let verified = match reverify_write_target(root, rel, &cfg.allowed_folders, &target) {
                Ok(path) => path,
                Err(error) => {
                    audit::record("file_access", "fs_write_file", "denied", rel, &error);
                    return Err(error);
                }
            };
            config::write_atomically(&verified, content)
                .map_err(|e| format!("atomic write failed: {e}"))?;
            audit::record(
                "file_access",
                "fs_write_file",
                "allowed",
                rel,
                &format!("{} bytes ({mode})", content.len()),
            );
            Ok(json!({ "path": rel, "bytes_written": content.len() }))
        }
        _ => Err(format!("unknown file bridge tool: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muse-fb-test-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn denylist_blocks_roots_app_dirs_and_secrets() {
        let app_dir = temp_dir("appdir");
        let root = if cfg!(windows) {
            PathBuf::from(r"C:\")
        } else {
            PathBuf::from("/")
        };
        assert!(is_denied_grant_path(&root, &[]).is_some());
        assert!(is_denied_grant_path(&app_dir, std::slice::from_ref(&app_dir)).is_some());
        assert!(is_denied_grant_path(Path::new("/home/alice/.ssh"), &[]).is_some());
        assert!(is_denied_grant_path(Path::new("/etc/nginx"), &[]).is_some());
        let _ = fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn raw_syntax_and_secret_components_are_rejected() {
        assert!(has_forbidden_raw_syntax("a\0b").is_some());
        assert!(has_forbidden_raw_syntax(r"\\server\share\a").is_some());
        assert!(has_forbidden_raw_syntax("note.txt:stream").is_some());
        assert!(has_forbidden_raw_syntax("notes/todo.txt").is_none());
        assert!(is_denied_secret_component(".env"));
        assert!(is_denied_secret_component(".env.local"));
        assert!(is_denied_secret_component(".git"));
        assert!(is_denied_secret_component("private.key"));
        assert!(is_denied_secret_component("credentials.json"));
        assert!(!is_denied_secret_component("README.md"));
    }

    #[test]
    fn traversal_and_readonly_write_are_blocked() {
        let dir = temp_dir("scope");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        fs::write(root.join("hello.txt"), "hi").expect("write");
        let grants = vec![root.to_string_lossy().to_string()];

        assert!(resolve_scoped_path(&grants[0], "../escape.txt", &grants, false).is_err());
        assert!(resolve_scoped_path(&grants[0], ".env", &grants, false).is_err());
        assert!(resolve_scoped_path(&grants[0], "hello.txt", &grants, false).is_ok());

        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            allowed_folders: grants.clone(),
        };
        assert!(tool_definitions(FileAccessLevel::Off).is_empty());
        assert_eq!(tool_definitions(FileAccessLevel::ReadOnly).len(), 3);
        assert_eq!(tool_definitions(FileAccessLevel::ReadWriteAsk).len(), 4);
        assert!(call_tool(
            "fs_write_file",
            &json!({"root": grants[0], "path": "new.txt", "content": "x"}),
            &cfg
        )
        .is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_blocked() {
        let dir = temp_dir("sym");
        let outside = temp_dir("sym-out");
        fs::write(outside.join("secret.txt"), "nope").expect("write secret");
        let link = dir.join("escape.txt");
        std::os::unix::fs::symlink(outside.join("secret.txt"), &link).expect("symlink");
        let grants = vec![fs::canonicalize(&dir)
            .expect("canon")
            .to_string_lossy()
            .to_string()];
        assert!(resolve_scoped_path(&grants[0], "escape.txt", &grants, false).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn reverify_write_target_rejects_path_mismatch() {
        let dir = temp_dir("toctou-mismatch");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        let grants = vec![clean_display_path(&root)];
        let (_, target) = resolve_scoped_path(&grants[0], "ok.txt", &grants, true).expect("ok");
        assert!(reverify_write_target(&grants[0], "ok.txt", &grants, &target).is_ok());
        assert!(
            reverify_write_target(&grants[0], "ok.txt", &grants, &root.join("other.txt")).is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn reverify_write_target_blocks_symlink_swap_after_approval() {
        let dir = temp_dir("toctou-swap");
        let outside = temp_dir("toctou-out");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        let grants = vec![root.to_string_lossy().to_string()];
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("mkdir sub");
        let (_, expected) =
            resolve_scoped_path(&grants[0], "sub/note.txt", &grants, true).expect("pre-check");
        fs::remove_dir_all(&sub).expect("remove sub");
        std::os::unix::fs::symlink(&outside, &sub).expect("symlink swap");
        assert!(reverify_write_target(&grants[0], "sub/note.txt", &grants, &expected).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn rate_limiter_enforces_window() {
        let mut limiter = RateLimiter::new();
        let start = Instant::now();
        assert!(limiter.allow(start, 2, Duration::from_secs(60)));
        assert!(limiter.allow(start + Duration::from_secs(1), 2, Duration::from_secs(60)));
        assert!(!limiter.allow(start + Duration::from_secs(2), 2, Duration::from_secs(60)));
        assert!(limiter.allow(start + Duration::from_secs(61), 2, Duration::from_secs(60)));
    }
}
