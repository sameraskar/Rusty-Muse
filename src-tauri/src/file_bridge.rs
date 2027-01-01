//! Scoped local file access bridge exposed through the localhost MCP server.
//!
//! Disabled by default (`FileAccessLevel::Off`). Once enabled for explicitly
//! granted folders, defaults are allowed maximum (`approval_default = Allow`,
//! `show_dotfiles = true`, `follow_symlinks = true` strictly inside the
//! canonical grant, `chunked_transfer = true`, 25 MB max file, 5 MB max chunk).
//! Users can tighten any of those in Rusty Options (`Ask` approval, hide
//! dotfiles, block symlinks, lower size limits).
//!
//! Hard boundaries that ALWAYS remain enforced:
//! - Path traversal (`..`), UNC/device prefixes, NTFS ADS, and NUL bytes.
//! - System, home-root, browser-profile, and Rusty Muse app/tunnel directories.
//! - Credential/secret names (`is_denied_secret_component`, after trailing
//!   dots and spaces are stripped): `.env`, `.env.*`, `.ssh`, `.aws`,
//!   `.gnupg`, `.kube`, `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`,
//!   `.netrc`, `.npmrc`, `.git-credentials`, `.pgpass`, `.envrc`, `.docker`,
//!   names starting with `credentials` or `secrets`, and the key and keystore
//!   extensions `.pem`, `.key`, `.p12`, `.pfx`, `.kdbx`, `.jks`, `.keystore`
//!   and `.ppk`.
//! - Canonical confinement strictly inside a granted folder.
//! - Whole-file writes go through `util::write_atomically`: an exclusively
//!   created, randomly named temp file that never opens a planted name.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{ApprovalDefault, FileAccessConfig, FileAccessLevel};
use crate::util::{base64_decode, base64_encode, RateLimiter};
use crate::{audit, dialogs};

pub const MAX_DIR_ENTRIES: usize = 500;
pub const RATE_LIMIT_MAX: usize = 60;
pub const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);

static FILE_RATE: Mutex<Option<RateLimiter>> = Mutex::new(None);
static APP_DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Records Rusty Muse's own directories so runtime file-bridge resolution and
/// config sanitization always reject them even if a grant is swapped later.
pub fn set_app_dirs(dirs: Vec<PathBuf>) {
    if let Ok(mut slot) = APP_DIRS.lock() {
        *slot = dirs;
    }
}

/// Returns Rusty Muse's own registered directories for grant-denylist checks.
pub fn current_app_dirs() -> Vec<PathBuf> {
    APP_DIRS.lock().map(|slot| slot.clone()).unwrap_or_default()
}

/// Trims trailing path separators while preserving filesystem roots (`/` or `C:\`).
pub(crate) fn trim_grant_trailing_seps(raw: &str) -> String {
    let mut s = raw.to_string();
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        let bytes = s.as_bytes();
        if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            break;
        }
        s.pop();
    }
    s
}

fn is_ancestor_symlink_or_junction(path: &Path, meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_type().is_symlink() {
            return true;
        }
        // Only treat redirecting reparse points (junctions / mount points) on
        // ancestors as links so non-redirecting cloud placeholders (e.g.
        // OneDrive) do not reject legitimate folders.
        let is_reparse = meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        is_reparse && fs::read_link(path).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        meta.file_type().is_symlink()
    }
}

/// Walks every component of a grant root path to detect trailing-slash or
/// ancestor symlink/junction swaps (A11-01). When `require_exists` is true,
/// returns `Err` if the grant folder does not exist.
fn check_grant_path_not_symlink(raw: &str, require_exists: bool) -> Result<PathBuf, String> {
    let cleaned = trim_grant_trailing_seps(&clean_display_path(Path::new(raw)));
    let path = Path::new(&cleaned);
    let mut cur = PathBuf::new();
    let mut comps = path.components().peekable();
    let mut saw_normal = false;
    while let Some(comp) = comps.next() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                cur.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err("granted folder cannot contain path traversal components".to_string());
            }
            Component::Normal(part) => {
                saw_normal = true;
                cur.push(part);
                let is_leaf = comps.peek().is_none();
                match fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        let blocked = if is_leaf {
                            is_symlink_or_reparse(&meta)
                        } else {
                            is_ancestor_symlink_or_junction(&cur, &meta)
                        };
                        if blocked {
                            return Err(
                                "granted folder or an ancestor cannot be a symlink or reparse point"
                                    .to_string(),
                            );
                        }
                    }
                    Err(_) if require_exists => {
                        return Err("granted folder does not exist".to_string());
                    }
                    Err(_) => {}
                }
            }
        }
    }
    if !saw_normal && require_exists {
        return Err("granted folder cannot be a filesystem root".to_string());
    }
    Ok(cur)
}

/// True when a saved `allowed_folders` entry is non-empty, not forbidden raw
/// syntax, not a symlink/reparse point (at leaf or ancestor), and not a denied
/// grant path.
pub(crate) fn grant_entry_allowed(entry: &str, app_dirs: &[PathBuf]) -> bool {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return false;
    }
    let cleaned = trim_grant_trailing_seps(&clean_display_path(Path::new(trimmed)));
    if has_forbidden_raw_syntax(&cleaned).is_some() {
        return false;
    }
    let Ok(checked) = check_grant_path_not_symlink(&cleaned, false) else {
        return false;
    };
    let check_path = fs::canonicalize(&checked).unwrap_or(checked);
    is_denied_grant_path(&check_path, app_dirs).is_none()
}

fn check_rate_limit() -> Result<(), String> {
    let mut slot = FILE_RATE.lock().expect("file rate limiter lock");
    let limiter = slot.get_or_insert_with(RateLimiter::new);
    if limiter.allow(Instant::now(), RATE_LIMIT_MAX, RATE_LIMIT_WINDOW) {
        Ok(())
    } else {
        Err("rate limit exceeded (max 60 file bridge requests per minute)".to_string())
    }
}

fn normalize_path_for_prefix(path: &Path) -> String {
    let cleaned = clean_display_path(path);
    let mut s = cleaned.replace('\\', "/");
    if cfg!(windows) {
        s.make_ascii_lowercase();
    }
    while s.len() > 1 && s.ends_with('/') {
        if cfg!(windows) && s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    s
}

fn path_same_or_under(child: &str, parent: &str) -> bool {
    if child == parent {
        return true;
    }
    if parent.ends_with('/') {
        child.starts_with(parent)
    } else {
        child
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Checks whether a canonicalized folder may NOT be granted for file access.
pub fn is_denied_grant_path(canonical: &Path, app_dirs: &[PathBuf]) -> Option<&'static str> {
    if canonical.parent().is_none() {
        return Some("filesystem root cannot be granted");
    }
    let normalized = canonical.to_string_lossy().to_ascii_lowercase();
    let slash_norm = normalized.replace('\\', "/");
    let canon_cmp = normalize_path_for_prefix(canonical);

    for var in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(var) {
            let home_path = PathBuf::from(home);
            let home_raw_cmp = normalize_path_for_prefix(&home_path);
            if path_same_or_under(&home_raw_cmp, &canon_cmp) {
                return Some("home root directory or its ancestor cannot be granted");
            }
            if let Ok(home_canon) = fs::canonicalize(&home_path) {
                let home_canon_cmp = normalize_path_for_prefix(&home_canon);
                if path_same_or_under(&home_canon_cmp, &canon_cmp) {
                    return Some("home root directory or its ancestor cannot be granted");
                }
            }
        }
    }

    for app_dir in app_dirs {
        let cmp = fs::canonicalize(app_dir).unwrap_or_else(|_| app_dir.clone());
        let cmp_norm = normalize_path_for_prefix(&cmp);
        if path_same_or_under(&canon_cmp, &cmp_norm) || path_same_or_under(&cmp_norm, &canon_cmp) {
            return Some("Rusty Muse own config/profile/log/tunnel directories cannot be granted");
        }
    }

    let exact_or_under_unix = [
        "/etc", "/usr", "/bin", "/sbin", "/var", "/proc", "/sys", "/dev", "/boot", "/root", "/run",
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
        "/.local/share/keyrings",
        "/.local/share/kwalletd",
        "/.password-store",
        "/.var/app",
        "/appdata",
        "/localappdata",
        "/google/chrome",
        "/microsoft/edge",
        "/mozilla/firefox",
        "/.mozilla/firefox",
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

/// Credential/secret filenames ALWAYS blocked even when dotfiles are shown.
pub fn is_denied_secret_component(name: &str) -> bool {
    // Windows drops trailing dots and spaces when it opens a name, so
    // `.env. ` reaches `.env`; match the name the filesystem will use.
    let lower = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || matches!(
            lower.as_str(),
            ".ssh"
                | ".aws"
                | ".gnupg"
                | ".kube"
                | "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
                | "id_dsa"
                | ".netrc"
                | ".npmrc"
                | ".git-credentials"
                | ".pgpass"
                | ".envrc"
                | ".docker"
        )
        || lower.starts_with("credentials")
        || lower.starts_with("secrets")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
        || lower.ends_with(".kdbx")
        || lower.ends_with(".jks")
        || lower.ends_with(".keystore")
        || lower.ends_with(".ppk")
}

/// Checks whether a filename is blocked under the active `show_dotfiles` setting.
pub fn is_component_hidden(name: &str, show_dotfiles: bool) -> bool {
    if is_denied_secret_component(name) {
        return true;
    }
    !show_dotfiles && name.starts_with('.')
}

/// True when any segment of `resolved` beneath `canon_root` is a secret name
/// or (when `show_dotfiles` is false) a dotfile/dotdir.
fn path_has_hidden_segment(canon_root: &Path, resolved: &Path, show_dotfiles: bool) -> bool {
    let Ok(rel_canon) = resolved.strip_prefix(canon_root) else {
        return true;
    };
    for component in rel_canon.components() {
        if let Component::Normal(part) = component {
            let text = part.to_string_lossy();
            if is_denied_secret_component(&text) || (!show_dotfiles && text.starts_with('.')) {
                return true;
            }
        }
    }
    false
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

fn check_components(
    root: &Path,
    relative: &Path,
    show_dotfiles: bool,
    follow_symlinks: bool,
) -> Result<PathBuf, String> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if is_denied_secret_component(&text) {
                    return Err(format!("credential or secret path is blocked: {text}"));
                }
                if !show_dotfiles && text.starts_with('.') {
                    return Err(format!("dotfile path is hidden by settings: {text}"));
                }
                current.push(part);
                if let Ok(meta) = fs::symlink_metadata(&current) {
                    if is_symlink_or_reparse(&meta) && !follow_symlinks {
                        return Err("symlink, junction, or reparse point is blocked by settings"
                            .to_string());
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

/// Resolves `relative_raw` under a granted canonical root with full options.
/// Even when `follow_symlinks` is `true`, canonicalized targets MUST stay
/// strictly inside `canonical_root` and never land on a denied secret name.
pub fn resolve_scoped_path_with_opts(
    root_raw: &str,
    relative_raw: &str,
    allowed_roots: &[String],
    allow_missing_leaf: bool,
    show_dotfiles: bool,
    follow_symlinks: bool,
) -> Result<(PathBuf, PathBuf), String> {
    let cleaned_root = trim_grant_trailing_seps(&clean_display_path(Path::new(root_raw)));
    if let Some(reason) = has_forbidden_raw_syntax(&cleaned_root) {
        return Err(reason.to_string());
    }
    if let Some(reason) = has_forbidden_raw_syntax(relative_raw) {
        return Err(reason.to_string());
    }
    let checked_root = check_grant_path_not_symlink(&cleaned_root, true)?;
    let canonical_root =
        fs::canonicalize(&checked_root).map_err(|_| "granted folder does not exist".to_string())?;
    let app_dirs = current_app_dirs();
    if let Some(reason) = is_denied_grant_path(&canonical_root, &app_dirs) {
        return Err(reason.to_string());
    }

    let is_granted = allowed_roots.iter().any(|entry| {
        let entry_clean = trim_grant_trailing_seps(&clean_display_path(Path::new(entry)));
        if has_forbidden_raw_syntax(&entry_clean).is_some() {
            return false;
        }
        check_grant_path_not_symlink(&entry_clean, true)
            .and_then(|checked| {
                fs::canonicalize(&checked).map_err(|_| "granted folder does not exist".to_string())
            })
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
    let candidate = check_components(&canonical_root, relative, show_dotfiles, follow_symlinks)?;
    let resolved = if candidate.exists() {
        fs::canonicalize(&candidate).map_err(|_| "could not resolve path".to_string())?
    } else if allow_missing_leaf {
        if fs::symlink_metadata(&candidate).is_ok() {
            return Err("dangling symlink target is forbidden".to_string());
        }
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
    // Re-check resolved segments inside the grant so a symlink cannot alias a
    // secret file or bypass `show_dotfiles: false`.
    if let Ok(rel_canon) = resolved.strip_prefix(&canonical_root) {
        for component in rel_canon.components() {
            if let Component::Normal(part) = component {
                let text = part.to_string_lossy();
                if is_denied_secret_component(&text) {
                    return Err(format!(
                        "resolved path hits blocked secret component: {text}"
                    ));
                }
                if !show_dotfiles && text.starts_with('.') {
                    return Err(format!(
                        "resolved path hits hidden dotfile component: {text}"
                    ));
                }
            }
        }
    }
    Ok((canonical_root, resolved))
}

/// Backward-compatible strict resolver used by existing tests.
#[cfg(test)]
pub fn resolve_scoped_path(
    root_raw: &str,
    relative_raw: &str,
    allowed_roots: &[String],
    allow_missing_leaf: bool,
) -> Result<(PathBuf, PathBuf), String> {
    resolve_scoped_path_with_opts(
        root_raw,
        relative_raw,
        allowed_roots,
        allow_missing_leaf,
        false,
        false,
    )
}

/// Re-verifies canonical confinement right before writing so a symlink or
/// directory swap during the approval dialog cannot escape the grant (TOCTOU).
pub fn reverify_write_target_with_opts(
    root: &str,
    rel: &str,
    allowed_folders: &[String],
    expected_target: &Path,
    show_dotfiles: bool,
    follow_symlinks: bool,
) -> Result<PathBuf, String> {
    let (_, verified) = resolve_scoped_path_with_opts(
        root,
        rel,
        allowed_folders,
        true,
        show_dotfiles,
        follow_symlinks,
    )?;
    if verified != expected_target {
        return Err("target path changed during approval; write aborted".to_string());
    }
    Ok(verified)
}

/// Re-checks live file-access configuration and kill epoch after an approval
/// dialog closes and before any bytes are written.
pub(crate) fn verify_post_approval_write(
    live_cfg: &FileAccessConfig,
    target: &Path,
    epoch_before: u64,
    epoch_now: u64,
) -> Result<(), String> {
    if !crate::computer_use::approval_still_valid(epoch_before, epoch_now) {
        return Err("approval voided by the kill switch".to_string());
    }
    if live_cfg.level != FileAccessLevel::ReadWriteAsk {
        return Err("file write was disabled during approval".to_string());
    }
    let app_dirs = current_app_dirs();
    let allowed = live_cfg.allowed_folders.iter().any(|entry| {
        let entry_clean = trim_grant_trailing_seps(&clean_display_path(Path::new(entry)));
        if has_forbidden_raw_syntax(&entry_clean).is_some() {
            return false;
        }
        check_grant_path_not_symlink(&entry_clean, true)
            .and_then(|checked| {
                fs::canonicalize(&checked).map_err(|_| "granted folder does not exist".to_string())
            })
            .map(|granted| {
                is_denied_grant_path(&granted, &app_dirs).is_none()
                    && target.starts_with(&granted)
                    && !path_has_hidden_segment(&granted, target, live_cfg.show_dotfiles)
            })
            .unwrap_or(false)
    });
    if !allowed {
        return Err("folder grant or dotfile policy changed during approval".to_string());
    }
    Ok(())
}

/// Refuses starting a file write approval dialog while another approval or
/// kill switch modal is already open, preventing stacked dialogs and pool exhaustion.
pub(crate) fn check_write_approval_allowed(modal_open: bool) -> Result<(), &'static str> {
    if modal_open {
        return Err(
            "file write approval refused while another approval or kill switch dialog is already open",
        );
    }
    Ok(())
}

/// Re-checks live chunking and size limits after an approval dialog returns.
pub(crate) fn verify_post_approval_write_caps(
    live_cfg: &FileAccessConfig,
    offset: u64,
    data_len: usize,
    end_pos: u64,
) -> Result<(), String> {
    if offset > 0 && !live_cfg.chunked_transfer {
        return Err("chunked offset writes were disabled during approval".to_string());
    }
    if data_len > live_cfg.max_chunk_bytes {
        return Err(format!(
            "chunk exceeds updated {} byte limit",
            live_cfg.max_chunk_bytes
        ));
    }
    if end_pos > live_cfg.max_file_bytes as u64 {
        return Err(format!(
            "write exceeds updated {} byte file limit",
            live_cfg.max_file_bytes
        ));
    }
    Ok(())
}

/// MCP tool descriptors exposed for the current file access level.
pub fn tool_definitions(level: FileAccessLevel) -> Vec<Value> {
    if level == FileAccessLevel::Off {
        return Vec::new();
    }
    let mut tools = vec![
        json!({
            "name": "fs_list_grants",
            "description": "List folders explicitly granted by the user in Rusty Options and the active file bridge settings.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "fs_list_dir",
            "description": "List entries inside a granted folder (capped at 500 entries; dotfiles and in-grant symlinks shown by default; secret files always blocked).",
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
            "description": "Read a text or binary file inside a granted folder (chunked by default; returns offset, limit, total, next_offset, eof, encoding utf8/base64; default caps 25 MB file / 5 MB chunk).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "root": { "type": "string" },
                    "path": { "type": "string" },
                    "offset": { "type": "integer", "default": 0 },
                    "limit": { "type": "integer" },
                    "encoding": { "type": "string", "enum": ["auto", "utf8", "base64"], "default": "auto" }
                },
                "required": ["root", "path"],
                "additionalProperties": false
            }
        }),
    ];
    if level == FileAccessLevel::ReadWriteAsk {
        tools.push(json!({
            "name": "fs_write_file",
            "description": "Write or chunk-append a UTF-8 or base64 file inside a granted folder (default Allow, configurable Ask in Rusty Options; default caps 25 MB file / 5 MB chunk).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "root": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                    "offset": { "type": "integer", "default": 0 },
                    "encoding": { "type": "string", "enum": ["utf8", "base64"], "default": "utf8" },
                    "truncate": { "type": "boolean" }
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

#[cfg(test)]
pub fn call_tool(name: &str, args: &Value, cfg: &FileAccessConfig) -> Result<Value, String> {
    call_tool_with_live_config(name, args, cfg, &|| cfg.clone())
}

pub fn call_tool_with_live_config(
    name: &str,
    args: &Value,
    cfg: &FileAccessConfig,
    live_cfg: &dyn Fn() -> FileAccessConfig,
) -> Result<Value, String> {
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
                "approval_default": cfg.approval_default,
                "show_dotfiles": cfg.show_dotfiles,
                "follow_symlinks": cfg.follow_symlinks,
                "chunked_transfer": cfg.chunked_transfer,
                "max_file_bytes": cfg.max_file_bytes,
                "max_chunk_bytes": cfg.max_chunk_bytes,
            }))
        }
        "fs_list_dir" => {
            let root = args
                .get("root")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing root".to_string())?;
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let (canon_root, target) = match resolve_scoped_path_with_opts(
                root,
                rel,
                &cfg.allowed_folders,
                false,
                cfg.show_dotfiles,
                cfg.follow_symlinks,
            ) {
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
                if is_component_hidden(&file_name, cfg.show_dotfiles) {
                    continue;
                }
                let Ok(lmeta) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                let is_link = is_symlink_or_reparse(&lmeta);
                if is_link {
                    if !cfg.follow_symlinks {
                        continue;
                    }
                    // Show symlink only when its canonical target stays inside the grant.
                    let Ok(resolved) = fs::canonicalize(entry.path()) else {
                        continue;
                    };
                    if !resolved.starts_with(&canon_root) {
                        continue;
                    }
                    if path_has_hidden_segment(&canon_root, &resolved, cfg.show_dotfiles) {
                        continue;
                    }
                    if let Ok(rmeta) = fs::metadata(&resolved) {
                        entries.push(json!({
                            "name": file_name,
                            "is_dir": rmeta.is_dir(),
                            "is_symlink": true,
                            "size": rmeta.len(),
                        }));
                    }
                } else {
                    entries.push(json!({
                        "name": file_name,
                        "is_dir": lmeta.is_dir(),
                        "is_symlink": false,
                        "size": lmeta.len(),
                    }));
                }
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
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
            let req_limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(cfg.max_chunk_bytes);
            if args.get("limit").and_then(Value::as_u64) == Some(0) {
                return Err("limit must be at least 1".to_string());
            }
            let encoding_req = args
                .get("encoding")
                .and_then(Value::as_str)
                .unwrap_or("auto");

            let (_, target) = match resolve_scoped_path_with_opts(
                root,
                rel,
                &cfg.allowed_folders,
                false,
                cfg.show_dotfiles,
                cfg.follow_symlinks,
            ) {
                Ok(pair) => pair,
                Err(error) => {
                    audit::record("file_access", "fs_read_file", "denied", rel, &error);
                    return Err(error);
                }
            };
            let meta = fs::metadata(&target).map_err(|e| format!("stat failed: {e}"))?;
            if !meta.is_file() {
                audit::record(
                    "file_access",
                    "fs_read_file",
                    "denied",
                    rel,
                    "not regular file",
                );
                return Err("target is not a regular file".to_string());
            }
            let total = meta.len();
            if total as usize > cfg.max_file_bytes {
                audit::record(
                    "file_access",
                    "fs_read_file",
                    "rejected",
                    rel,
                    "exceeds max_file_bytes",
                );
                return Err(format!(
                    "file exceeds configured {} byte limit",
                    cfg.max_file_bytes
                ));
            }
            if offset > total {
                return Err("offset exceeds file length".to_string());
            }
            let max_allowed_read = if cfg.chunked_transfer {
                req_limit.min(cfg.max_chunk_bytes)
            } else {
                if total as usize > cfg.max_chunk_bytes {
                    return Err(
                        "file exceeds single-read chunk limit; enable chunked_transfer".to_string(),
                    );
                }
                total as usize
            };

            let mut file = fs::File::open(&target).map_err(|e| format!("open failed: {e}"))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|e| format!("seek failed: {e}"))?;
            let remaining = (total - offset) as usize;
            let to_read = remaining.min(max_allowed_read);
            let mut slice = vec![0u8; to_read];
            file.read_exact(&mut slice)
                .map_err(|e| format!("read failed: {e}"))?;

            let (encoding, content) = match encoding_req {
                "base64" => ("base64", base64_encode(&slice)),
                "utf8" => {
                    let text = String::from_utf8(slice).map_err(|_| {
                        "file slice is not valid UTF-8; use encoding=base64".to_string()
                    })?;
                    ("utf8", text)
                }
                _ => {
                    if slice.contains(&0) {
                        ("base64", base64_encode(&slice))
                    } else {
                        match String::from_utf8(slice) {
                            Ok(text) => ("utf8", text),
                            Err(err) => ("base64", base64_encode(&err.into_bytes())),
                        }
                    }
                }
            };
            let next_offset = offset + to_read as u64;
            let eof = next_offset >= total;
            audit::record(
                "file_access",
                "fs_read_file",
                "allowed",
                rel,
                &format!("offset={offset} len={to_read} total={total} enc={encoding}"),
            );
            Ok(json!({
                "path": rel,
                "encoding": encoding,
                "content": content,
                "offset": offset,
                "length": to_read,
                "total": total,
                "next_offset": if eof { Value::Null } else { json!(next_offset) },
                "eof": eof,
            }))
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
            let raw_content = args
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing content".to_string())?;
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
            let encoding = args
                .get("encoding")
                .and_then(Value::as_str)
                .unwrap_or("utf8");
            let truncate = args
                .get("truncate")
                .and_then(Value::as_bool)
                .unwrap_or(offset == 0);

            if offset > 0 && !cfg.chunked_transfer {
                return Err("chunked offset writes are disabled by settings".to_string());
            }

            let data = match encoding {
                "base64" => base64_decode(raw_content)?,
                "utf8" => raw_content.as_bytes().to_vec(),
                _ => return Err("encoding must be 'utf8' or 'base64'".to_string()),
            };
            if data.len() > cfg.max_chunk_bytes {
                audit::record(
                    "file_access",
                    "fs_write_file",
                    "rejected",
                    rel,
                    "chunk exceeds max_chunk_bytes",
                );
                return Err(format!(
                    "chunk exceeds configured {} byte limit",
                    cfg.max_chunk_bytes
                ));
            }
            let end_pos = offset
                .checked_add(data.len() as u64)
                .ok_or_else(|| "write offset overflow".to_string())?;
            if end_pos as usize > cfg.max_file_bytes {
                audit::record(
                    "file_access",
                    "fs_write_file",
                    "rejected",
                    rel,
                    "exceeds max_file_bytes",
                );
                return Err(format!(
                    "write exceeds configured {} byte file limit",
                    cfg.max_file_bytes
                ));
            }

            let (_, target) = match resolve_scoped_path_with_opts(
                root,
                rel,
                &cfg.allowed_folders,
                true,
                cfg.show_dotfiles,
                cfg.follow_symlinks,
            ) {
                Ok(pair) => pair,
                Err(error) => {
                    audit::record("file_access", "fs_write_file", "denied", rel, &error);
                    return Err(error);
                }
            };
            let mode = if target.exists() {
                if truncate && offset == 0 {
                    "overwrite existing file"
                } else {
                    "write chunk"
                }
            } else {
                "create new file"
            };
            let epoch_before = crate::computer_use::kill_epoch();
            if cfg.approval_default == ApprovalDefault::Ask {
                if let Err(reason) = check_write_approval_allowed(crate::own_ui::modal_open()) {
                    audit::record("file_access", "fs_write_file", "denied", rel, reason);
                    return Err(reason.to_string());
                }
                let detail = format!(
                    "Path: {}\nAction: {mode}\nOffset: {offset}\nSize: {} bytes ({encoding})\n\nApprove this write?",
                    target.display(),
                    data.len()
                );
                let outcome = dialogs::ask_bridge_approval(
                    "Rusty Muse file write approval",
                    "Allow local file write?",
                    &detail,
                );
                if outcome != dialogs::ApprovalOutcome::Approved {
                    let reason = dialogs::approval_audit_reason(outcome);
                    audit::record("file_access", "fs_write_file", "denied", rel, reason);
                    if matches!(
                        outcome,
                        dialogs::ApprovalOutcome::TimedOut | dialogs::ApprovalOutcome::Busy
                    ) {
                        return Err(reason.to_string());
                    }
                    return Err("user denied file write".to_string());
                }
            }
            let fresh_cfg = live_cfg();
            if let Err(error) = verify_post_approval_write(
                &fresh_cfg,
                &target,
                epoch_before,
                crate::computer_use::kill_epoch(),
            ) {
                audit::record("file_access", "fs_write_file", "denied", rel, &error);
                return Err(error);
            }
            let caps = verify_post_approval_write_caps(&fresh_cfg, offset, data.len(), end_pos);
            if let Err(error) = caps {
                audit::record("file_access", "fs_write_file", "denied", rel, &error);
                return Err(error);
            }
            let verified = match reverify_write_target_with_opts(
                root,
                rel,
                &fresh_cfg.allowed_folders,
                &target,
                fresh_cfg.show_dotfiles,
                fresh_cfg.follow_symlinks,
            ) {
                Ok(path) => path,
                Err(error) => {
                    audit::record("file_access", "fs_write_file", "denied", rel, &error);
                    return Err(error);
                }
            };

            let total = if truncate && offset == 0 {
                crate::util::write_atomically(&verified, &data)
                    .map_err(|e| format!("atomic write failed: {e}"))?;
                data.len() as u64
            } else {
                let mut file = open_chunk_write_nofollow(&verified)?;
                file.seek(SeekFrom::Start(offset))
                    .map_err(|e| format!("seek failed: {e}"))?;
                file.write_all(&data)
                    .map_err(|e| format!("write failed: {e}"))?;
                file.sync_all().map_err(|e| format!("sync failed: {e}"))?;
                file.metadata()
                    .map(|m| m.len())
                    .unwrap_or(offset + data.len() as u64)
            };
            let next_offset = offset + data.len() as u64;
            audit::record(
                "file_access",
                "fs_write_file",
                "allowed",
                rel,
                &format!(
                    "offset={offset} bytes={} total={total} ({mode})",
                    data.len()
                ),
            );
            Ok(json!({
                "path": rel,
                "bytes_written": data.len(),
                "offset": offset,
                "total": total,
                "next_offset": next_offset,
                "eof": next_offset >= total,
            }))
        }
        _ => Err(format!("unknown file bridge tool: {name}")),
    }
}

/// True when a Windows reparse tag redirects path resolution (name-surrogate
/// tags such as symlinks and junctions/mount points, or AppExecLinks). Unknown
/// tag `0` fails closed. Non-redirecting cloud placeholder tags (for example
/// OneDrive `IO_REPARSE_TAG_CLOUD*`, `0x9000_xx1A`) return `false` so chunked
/// writes into cloud-synced folders keep working.
#[cfg(any(windows, test))]
fn is_redirecting_reparse_tag(tag: u32) -> bool {
    const REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
    const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
    tag == 0
        || (tag & REPARSE_TAG_NAME_SURROGATE) != 0
        || matches!(
            tag,
            IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_APPEXECLINK
        )
}

#[cfg(windows)]
fn check_opened_chunk_handle(file: &fs::File) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;

    #[repr(C)]
    struct FileAttributeTagInfo {
        file_attributes: u32,
        reparse_tag: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut core::ffi::c_void,
            file_information_class: i32,
            file_information: *mut core::ffi::c_void,
            buffer_size: u32,
        ) -> i32;
    }

    let mut info = FileAttributeTagInfo {
        file_attributes: 0,
        reparse_tag: 0,
    };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ATTRIBUTE_TAG_INFO_CLASS,
            (&mut info as *mut FileAttributeTagInfo).cast(),
            std::mem::size_of::<FileAttributeTagInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err("could not verify opened chunk target handle attributes".to_string());
    }
    if info.file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err("refusing to open directory for chunk write".to_string());
    }
    if info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && is_redirecting_reparse_tag(info.reparse_tag)
    {
        return Err("refusing to open symlink target directly".to_string());
    }
    Ok(())
}

/// Opens `path` for chunked read/write without following a symlink or Windows
/// redirecting reparse point (closing the metadata-then-open TOCTOU window).
fn open_chunk_write_nofollow(path: &Path) -> Result<fs::File, String> {
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0o400000;
        opts.custom_flags(O_NOFOLLOW);
    }
    #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0o100000;
        opts.custom_flags(O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|e| {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if is_symlink_or_reparse(&meta) {
                return "refusing to open symlink target directly".to_string();
            }
        }
        format!("open for chunk write failed: {e}")
    })?;
    let meta = file
        .metadata()
        .map_err(|e| format!("metadata check on opened chunk target failed: {e}"))?;
    #[cfg(windows)]
    {
        check_opened_chunk_handle(&file)?;
        if !meta.is_file() {
            return Err("refusing to open symlink target directly".to_string());
        }
    }
    #[cfg(not(windows))]
    {
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            return Err("refusing to open symlink target directly".to_string());
        }
    }
    Ok(file)
}

/// Creates a temporary directory outside denied grant markers (such as
/// Windows `AppData\Local\Temp`) so file-bridge tests run with real denylist
/// enforcement on both Windows and Linux.
#[cfg(test)]
pub(crate) fn safe_test_dir(label: &str) -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("RUNNER_TEMP")
        .map(PathBuf::from)
        .filter(|p| is_denied_grant_path(p, &[]).is_none())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
                .filter(|p| is_denied_grant_path(p, &[]).is_none())
        })
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(windows))]
    let base = std::env::temp_dir();
    let dir = base.join(format!("muse-fb-test-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{for_each_case, Rng, SEEDS};

    fn temp_dir(label: &str) -> PathBuf {
        safe_test_dir(label)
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
    fn raw_syntax_and_secret_vs_generic_dotfiles() {
        assert!(has_forbidden_raw_syntax("a\0b").is_some());
        assert!(has_forbidden_raw_syntax(r"\\server\share\a").is_some());
        assert!(has_forbidden_raw_syntax("note.txt:stream").is_some());
        assert!(has_forbidden_raw_syntax("notes/todo.txt").is_none());
        assert!(is_denied_secret_component(".env"));
        assert!(is_denied_secret_component(".env.local"));
        assert!(is_denied_secret_component("private.key"));
        assert!(is_denied_secret_component("credentials.json"));
        // Generic dotfiles follow show_dotfiles (default true).
        assert!(!is_component_hidden(".gitignore", true));
        assert!(is_component_hidden(".gitignore", false));
        // Secret files stay blocked even when show_dotfiles is true.
        assert!(is_component_hidden(".env", true));
        assert!(is_component_hidden(".ssh", true));
    }

    #[test]
    fn chunked_read_write_and_binary_base64_round_trip() {
        let dir = temp_dir("chunked");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        let grant = clean_display_path(&root);
        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadWriteAsk,
            allowed_folders: vec![grant.clone()],
            ..FileAccessConfig::default()
        };
        assert_eq!(cfg.approval_default, ApprovalDefault::Allow);
        assert!(cfg.show_dotfiles);
        assert!(cfg.follow_symlinks);
        assert!(cfg.chunked_transfer);
        assert_eq!(cfg.max_file_bytes, 25 * 1024 * 1024);
        assert_eq!(cfg.max_chunk_bytes, 5 * 1024 * 1024);

        // Two-chunk UTF-8 write + chunked read.
        call_tool(
            "fs_write_file",
            &json!({"root": grant, "path": "big.txt", "content": "hello ", "offset": 0, "truncate": true}),
            &cfg,
        )
        .expect("chunk 1");
        call_tool(
            "fs_write_file",
            &json!({"root": grant, "path": "big.txt", "content": "world!", "offset": 6}),
            &cfg,
        )
        .expect("chunk 2");

        let r1 = call_tool(
            "fs_read_file",
            &json!({"root": grant, "path": "big.txt", "offset": 0, "limit": 6}),
            &cfg,
        )
        .expect("read 1");
        assert_eq!(r1["content"], "hello ");
        assert_eq!(r1["total"], 12);
        assert_eq!(r1["next_offset"], 6);
        assert_eq!(r1["eof"], false);

        let r2 = call_tool(
            "fs_read_file",
            &json!({"root": grant, "path": "big.txt", "offset": 6, "limit": 10}),
            &cfg,
        )
        .expect("read 2");
        assert_eq!(r2["content"], "world!");
        assert_eq!(r2["eof"], true);

        // Binary base64 round-trip.
        let bytes = [0u8, 1, 2, 255, 128, 64];
        let b64 = base64_encode(&bytes);
        call_tool(
            "fs_write_file",
            &json!({"root": grant, "path": "bin.dat", "content": b64, "encoding": "base64"}),
            &cfg,
        )
        .expect("write bin");
        let rb = call_tool(
            "fs_read_file",
            &json!({"root": grant, "path": "bin.dat"}),
            &cfg,
        )
        .expect("read bin");
        assert_eq!(rb["encoding"], "base64");
        assert_eq!(
            base64_decode(rb["content"].as_str().expect("b64")).expect("decode"),
            bytes
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn traversal_and_readonly_write_are_blocked() {
        let dir = temp_dir("scope");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        fs::write(root.join("hello.txt"), "hi").expect("write");
        let grants = vec![clean_display_path(&root)];

        assert!(resolve_scoped_path(&grants[0], "../escape.txt", &grants, false).is_err());
        assert!(resolve_scoped_path(&grants[0], ".env", &grants, false).is_err());
        assert!(resolve_scoped_path(&grants[0], "hello.txt", &grants, false).is_ok());

        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            allowed_folders: grants.clone(),
            ..FileAccessConfig::default()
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
    fn symlink_policy_allows_in_grant_only_and_blocks_escape() {
        let dir = temp_dir("sym");
        let outside = temp_dir("sym-out");
        let root = fs::canonicalize(&dir).expect("canon");
        let grants = vec![root.to_string_lossy().to_string()];
        fs::write(root.join("real.txt"), "inside").expect("write real");
        fs::write(outside.join("secret.txt"), "nope").expect("write secret");
        std::os::unix::fs::symlink(root.join("real.txt"), root.join("in_link.txt"))
            .expect("in link");
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("escape.txt"))
            .expect("escape link");

        // Escaping symlink is ALWAYS blocked even with follow_symlinks = true.
        assert!(resolve_scoped_path_with_opts(
            &grants[0],
            "escape.txt",
            &grants,
            false,
            true,
            true
        )
        .is_err());
        // In-grant symlink allowed when follow_symlinks = true, blocked when false.
        assert!(resolve_scoped_path_with_opts(
            &grants[0],
            "in_link.txt",
            &grants,
            false,
            true,
            true
        )
        .is_ok());
        assert!(resolve_scoped_path_with_opts(
            &grants[0],
            "in_link.txt",
            &grants,
            false,
            true,
            false
        )
        .is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn reverify_write_target_rejects_path_mismatch() {
        let dir = temp_dir("toctou-mismatch");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        let grants = vec![clean_display_path(&root)];
        let (_, target) = resolve_scoped_path(&grants[0], "ok.txt", &grants, true).expect("ok");
        assert!(reverify_write_target_with_opts(
            &grants[0], "ok.txt", &grants, &target, true, true
        )
        .is_ok());
        assert!(reverify_write_target_with_opts(
            &grants[0],
            "ok.txt",
            &grants,
            &root.join("other.txt"),
            true,
            true
        )
        .is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Clears the shared rate limiter so filesystem tests that write many times
    /// never hit the 60 per minute cap.
    fn reset_rate_limit() {
        *FILE_RATE.lock().expect("file rate limiter lock") = None;
    }

    fn write_cfg(grant: &str) -> FileAccessConfig {
        FileAccessConfig {
            level: FileAccessLevel::ReadWriteAsk,
            allowed_folders: vec![grant.to_string()],
            ..FileAccessConfig::default()
        }
    }

    fn entry_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("list the folder")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn plant_link(pointee: &Path, at: &Path) {
        std::os::unix::fs::symlink(pointee, at).expect("plant symlink");
    }

    #[cfg(not(unix))]
    fn plant_link(_pointee: &Path, _at: &Path) {
        unreachable!("symlinks are only planted on unix");
    }

    /// Safe ASCII plus Latin-1 and multi-byte letters every CI filesystem accepts.
    const NAME_CHARS: &str = "abcxyzA019-_\u{e9}\u{fc}\u{df}\u{f1}\u{3a9}\u{20ac}\u{65e5}\u{672c}";

    fn random_file_name(rng: &mut Rng) -> String {
        let chars: Vec<char> = NAME_CHARS.chars().collect();
        let len = rng.int_in(1, 12) as usize;
        let stem: String = (0..len).map(|_| rng.pick(&chars)).collect();
        let ext = rng.pick(&[".txt", ".json", ".md", ".dat", ""]);
        format!("f_{stem}{ext}")
    }

    #[cfg(unix)]
    #[test]
    fn write_never_follows_a_planted_tmp_symlink_out_of_the_grant() {
        let dir = temp_dir("a01-plant");
        let outside = temp_dir("a01-plant-out");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        let grant = clean_display_path(&root);
        let victim = outside.join("victim.txt");
        fs::write(&victim, "safe").expect("write victim");
        std::os::unix::fs::symlink(&victim, root.join("a.txt.tmp")).expect("plant symlink");
        let cfg = write_cfg(&grant);
        assert_eq!(cfg.approval_default, ApprovalDefault::Allow);

        reset_rate_limit();
        call_tool(
            "fs_write_file",
            &json!({"root": grant, "path": "a.txt", "content": "PWNED"}),
            &cfg,
        )
        .expect("write a.txt");

        assert_eq!(fs::read_to_string(&victim).expect("read victim"), "safe");
        let meta = fs::symlink_metadata(root.join("a.txt")).expect("a.txt exists");
        assert!(meta.file_type().is_file(), "a.txt must be a regular file");
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).expect("read a.txt"),
            "PWNED"
        );
        assert_eq!(
            fs::read_link(root.join("a.txt.tmp")).expect("planted symlink is untouched"),
            victim
        );
        assert_eq!(
            entry_names(&root),
            vec!["a.txt".to_string(), "a.txt.tmp".to_string()],
            "no temp file may be left behind"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    // Feature: beta5-audit-fixes, Property 1: Atomic write never touches a pre-existing entry
    // **Validates: Requirements 2.1, 2.2, 2.3, 2.4**
    // Every case creates and removes real folders, so this runs 32 cases per
    // seed instead of test_support::ITERATIONS to keep CI fast.
    #[test]
    fn property_atomic_write_never_touches_a_pre_existing_entry() {
        const FS_ITERATIONS: usize = 32;
        let base = temp_dir("prop1");
        let mut case_no = 0usize;
        for_each_case(&SEEDS, FS_ITERATIONS, |rng| {
            case_no += 1;
            let case_dir = base.join(format!("case-{case_no}"));
            let grant_dir = case_dir.join("grant");
            let outside_dir = case_dir.join("outside");
            fs::create_dir_all(&grant_dir).expect("grant dir");
            fs::create_dir_all(&outside_dir).expect("outside dir");
            let root = fs::canonicalize(&grant_dir).expect("canonicalize");
            let grant = clean_display_path(&root);
            let cfg = write_cfg(&grant);

            let name = random_file_name(rng);
            let siblings = [
                format!("{name}.tmp"),
                format!("{name}.tmp.tmp"),
                format!(".{name}.rmtmp"),
                format!("{name}~"),
                format!("{name}.bak"),
            ];
            let sibling = rng.pick(&siblings);
            let sibling_path = root.join(&sibling);
            let sibling_content = rng.ascii_string(32);
            let pointee = outside_dir.join("victim.txt");
            let linked = cfg!(unix) && rng.coin();
            if linked {
                fs::write(&pointee, &sibling_content).expect("write pointee");
                plant_link(&pointee, &sibling_path);
            } else {
                fs::write(&sibling_path, &sibling_content).expect("plant file");
            }
            if rng.coin() {
                fs::write(root.join(&name), "old content").expect("existing target");
            }
            let content = rng.ascii_string(64);

            reset_rate_limit();
            call_tool(
                "fs_write_file",
                &json!({"root": grant, "path": name, "content": content}),
                &cfg,
            )
            .expect("write through the bridge");

            assert_eq!(
                fs::read_to_string(root.join(&name)).expect("read target"),
                content
            );
            if linked {
                assert_eq!(
                    fs::read_link(&sibling_path).expect("sibling is still a symlink"),
                    pointee
                );
                assert_eq!(
                    fs::read_to_string(&pointee).expect("read pointee"),
                    sibling_content
                );
            } else {
                let meta = fs::symlink_metadata(&sibling_path).expect("sibling still exists");
                assert!(meta.is_file(), "sibling must stay a regular file");
                assert_eq!(
                    fs::read_to_string(&sibling_path).expect("read sibling"),
                    sibling_content
                );
            }
            let mut expected = vec![name, sibling];
            expected.sort();
            assert_eq!(
                entry_names(&root),
                expected,
                "no temp file may be left behind"
            );
            let _ = fs::remove_dir_all(&case_dir);
        });
        let _ = fs::remove_dir_all(&base);
    }

    // A-14: key stores, PuTTY keys, credential helpers and the Firefox profile.
    #[test]
    fn extra_secret_names_and_firefox_profile_are_blocked() {
        for name in [
            "store.jks",
            "release.keystore",
            "id.ppk",
            ".git-credentials",
            ".pgpass",
            ".envrc",
            ".docker",
        ] {
            assert!(is_denied_secret_component(name), "{name} must be blocked");
            assert!(is_component_hidden(name, true), "{name} must stay hidden");
        }
        assert!(is_denied_grant_path(Path::new("/home/a/.mozilla/firefox"), &[]).is_some());
    }

    // A-19: a zero limit is a caller error, not an empty successful read.
    #[test]
    fn read_with_zero_limit_is_refused() {
        let dir = temp_dir("limit-zero");
        let root = fs::canonicalize(&dir).expect("canonicalize");
        fs::write(root.join("small.txt"), "hello").expect("write small file");
        let grant = clean_display_path(&root);
        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            allowed_folders: vec![grant.clone()],
            ..FileAccessConfig::default()
        };
        reset_rate_limit();
        let result = call_tool(
            "fs_read_file",
            &json!({"root": grant, "path": "small.txt", "offset": 0, "limit": 0}),
            &cfg,
        );
        assert!(result.is_err(), "limit 0 must be refused, got {result:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Every name on the secret denylist, the A-14 additions included.
    const SECRET_NAMES: [&str; 24] = [
        ".env",
        ".env.local",
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        "id_rsa",
        "id_ed25519",
        ".netrc",
        ".npmrc",
        "credentials.json",
        "secrets.yaml",
        "a.pem",
        "a.key",
        "a.p12",
        "a.pfx",
        "db.kdbx",
        "store.jks",
        "release.keystore",
        "id.ppk",
        ".git-credentials",
        ".pgpass",
        ".envrc",
        ".docker",
    ];

    // Feature: beta5-audit-fixes, Property 13: Secret names stay blocked with trailing dots or spaces
    // **Validates: Requirements 10.1**
    #[test]
    fn property_secret_names_stay_blocked_with_trailing_dots_or_spaces() {
        use crate::test_support::ITERATIONS;
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let base = rng.pick(&SECRET_NAMES);
            let mut cased = String::new();
            for c in base.chars() {
                let upper = rng.coin();
                cased.push(if upper { c.to_ascii_uppercase() } else { c });
            }
            let suffix_len = rng.int_in(0, 4) as usize;
            let suffix: String = (0..suffix_len).map(|_| rng.pick(&['.', ' '])).collect();
            let name = format!("{cased}{suffix}");
            rng.note("name", &name);
            assert!(
                is_denied_secret_component(&name),
                "{name:?} must be blocked"
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_write_cannot_escape_grant_or_create_secret() {
        let base = temp_dir("f01-dangling");
        let grant_dir = base.join("grant");
        let outside_dir = base.join("outside");
        fs::create_dir_all(&grant_dir).expect("grant dir");
        fs::create_dir_all(&outside_dir).expect("outside dir");
        let root = fs::canonicalize(&grant_dir).expect("canonicalize grant");
        let outside = fs::canonicalize(&outside_dir).expect("canonicalize outside");
        let grant = clean_display_path(&root);

        let escaped = outside.join("escaped.txt");
        let secret = root.join(".env");
        plant_link(&escaped, &root.join("dangling.txt"));
        plant_link(&secret, &root.join("env_alias.txt"));

        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadWriteAsk,
            approval_default: ApprovalDefault::Allow,
            follow_symlinks: true,
            show_dotfiles: true,
            allowed_folders: vec![grant.clone()],
            ..FileAccessConfig::default()
        };

        reset_rate_limit();
        let res_escape = call_tool(
            "fs_write_file",
            &json!({
                "root": grant,
                "path": "dangling.txt",
                "content": "escaped",
                "truncate": false
            }),
            &cfg,
        );
        let res_secret = call_tool(
            "fs_write_file",
            &json!({
                "root": grant,
                "path": "env_alias.txt",
                "content": "TOKEN=1",
                "truncate": false
            }),
            &cfg,
        );

        assert!(
            res_escape.is_err(),
            "dangling symlink write must fail, got {res_escape:?}"
        );
        assert!(
            res_secret.is_err(),
            "dangling secret symlink write must fail, got {res_secret:?}"
        );
        assert!(!escaped.exists(), "outside target must not be created");
        assert!(!secret.exists(), "secret target must not be created");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_respect_show_dotfiles_false_and_hide_secret_targets_in_list_dir() {
        let base = temp_dir("f04-dot-link");
        let grant_dir = base.join("grant");
        let hidden_dir = grant_dir.join(".hidden");
        fs::create_dir_all(&hidden_dir).expect("hidden dir");
        fs::write(grant_dir.join(".env"), "SECRET=1").expect("write .env");
        fs::write(hidden_dir.join("note.txt"), "private").expect("write note");
        let root = fs::canonicalize(&grant_dir).expect("canonicalize grant");
        let grant = clean_display_path(&root);

        plant_link(&root.join(".env"), &root.join("env_link"));
        plant_link(&root.join(".hidden"), &root.join("dot_link"));

        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            show_dotfiles: false,
            follow_symlinks: true,
            allowed_folders: vec![grant.clone()],
            ..FileAccessConfig::default()
        };

        reset_rate_limit();
        let listed =
            call_tool("fs_list_dir", &json!({"root": grant, "path": ""}), &cfg).expect("list dir");
        let names: Vec<&str> = listed["entries"]
            .as_array()
            .expect("entries array")
            .iter()
            .filter_map(|e| e.get("name").and_then(Value::as_str))
            .collect();
        assert!(
            !names.contains(&"env_link"),
            "symlink to .env must be hidden in list_dir, got {names:?}"
        );
        assert!(
            !names.contains(&"dot_link"),
            "symlink to .hidden must be hidden in list_dir, got {names:?}"
        );

        let read_res = call_tool(
            "fs_read_file",
            &json!({"root": grant, "path": "dot_link/note.txt"}),
            &cfg,
        );
        assert!(
            read_res.is_err(),
            "reading through symlink into dotdir must fail when show_dotfiles is false"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn is_denied_grant_path_blocks_run_keyrings_and_home_ancestors() {
        for path in [
            "/run/user/1000",
            "/home/alice/.local/share/keyrings",
            "/home/alice/.local/share/kwalletd",
            "/home/alice/.password-store",
            "/home/alice/.var/app/org.mozilla.firefox",
        ] {
            assert!(
                is_denied_grant_path(Path::new(path), &[]).is_some(),
                "path must be denied: {path}"
            );
        }
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let home_path = PathBuf::from(home);
            if let Some(parent) = home_path.parent() {
                assert!(
                    is_denied_grant_path(parent, &[]).is_some(),
                    "home ancestor must be denied: {}",
                    parent.display()
                );
            }
        }
    }

    #[test]
    fn post_approval_write_rejects_revoked_folder_lowered_level_or_kill_switch() {
        let base = temp_dir("f03-post-approval");
        let root = fs::canonicalize(&base).expect("canonicalize");
        let grant = clean_display_path(&root);
        let target = root.join("doc.txt");

        let ok_cfg = write_cfg(&grant);
        assert!(verify_post_approval_write(&ok_cfg, &target, 7, 7).is_ok());

        let readonly_cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            ..ok_cfg.clone()
        };
        assert!(verify_post_approval_write(&readonly_cfg, &target, 7, 7).is_err());

        let off_cfg = FileAccessConfig {
            level: FileAccessLevel::Off,
            ..ok_cfg.clone()
        };
        assert!(verify_post_approval_write(&off_cfg, &target, 7, 7).is_err());

        let revoked_cfg = FileAccessConfig {
            allowed_folders: Vec::new(),
            ..ok_cfg.clone()
        };
        assert!(verify_post_approval_write(&revoked_cfg, &target, 7, 7).is_err());

        assert!(verify_post_approval_write(&ok_cfg, &target, 7, 8).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_replaced_grant_root_cannot_escape_or_bypass_denylist() {
        let base = temp_dir("a10-01-root-swap");
        let work = base.join("work");
        let ssh = base.join(".ssh");
        fs::create_dir_all(&work).expect("work dir");
        fs::create_dir_all(&ssh).expect("ssh dir");
        let auth_keys = ssh.join("authorized_keys");
        fs::write(&auth_keys, "ssh-ed25519 AAAA").expect("write authorized_keys");
        let grant_canon = fs::canonicalize(&work).expect("canon work");
        let grant = clean_display_path(&grant_canon);

        fs::remove_dir(&work).expect("remove work");
        plant_link(&ssh, &work);

        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadWriteAsk,
            approval_default: ApprovalDefault::Allow,
            show_dotfiles: false,
            follow_symlinks: false,
            allowed_folders: vec![grant.clone()],
            ..FileAccessConfig::default()
        };

        reset_rate_limit();
        let read_res = call_tool(
            "fs_read_file",
            &json!({"root": grant, "path": "authorized_keys"}),
            &cfg,
        );
        let write_res = call_tool(
            "fs_write_file",
            &json!({"root": grant, "path": "authorized_keys", "content": "injected"}),
            &cfg,
        );

        assert!(
            read_res.is_err(),
            "symlink-replaced grant root must not allow read: {read_res:?}"
        );
        assert!(
            write_res.is_err(),
            "symlink-replaced grant root must not allow write: {write_res:?}"
        );
        assert_eq!(
            fs::read_to_string(&auth_keys).expect("read authorized_keys"),
            "ssh-ed25519 AAAA"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn denied_grant_path_in_allowed_folders_is_blocked_at_runtime_and_load() {
        let denied = if cfg!(windows) {
            r"C:\Windows".to_string()
        } else {
            "/etc".to_string()
        };
        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            allowed_folders: vec![denied.clone()],
            ..FileAccessConfig::default()
        };
        reset_rate_limit();
        let list_args = json!({"root": denied, "path": ""});
        let res = call_tool("fs_list_dir", &list_args, &cfg);
        assert!(
            res.is_err(),
            "denied grant path in allowed_folders must fail closed at runtime: {res:?}"
        );

        let mut full = crate::config::Config {
            file_access: FileAccessConfig {
                allowed_folders: vec![denied, "/home/alice/.ssh".to_string()],
                ..FileAccessConfig::default()
            },
            ..crate::config::Config::default()
        };
        let _ = full.sanitize();
        assert!(
            full.file_access.allowed_folders.is_empty(),
            "sanitize must strip denied grant paths: {:?}",
            full.file_access.allowed_folders
        );
    }

    #[test]
    fn post_approval_write_caps_rejects_tightened_limits_and_disabled_chunking() {
        let base = FileAccessConfig {
            level: FileAccessLevel::ReadWriteAsk,
            chunked_transfer: true,
            max_chunk_bytes: 5 * 1024 * 1024,
            max_file_bytes: 25 * 1024 * 1024,
            ..FileAccessConfig::default()
        };
        assert!(verify_post_approval_write_caps(&base, 0, 1024, 1024).is_ok());

        let no_chunk = FileAccessConfig {
            chunked_transfer: false,
            ..base.clone()
        };
        assert!(verify_post_approval_write_caps(&no_chunk, 100, 10, 110).is_err());

        let small_chunk = FileAccessConfig {
            max_chunk_bytes: 1024,
            ..base.clone()
        };
        assert!(verify_post_approval_write_caps(&small_chunk, 0, 2048, 2048).is_err());

        let small_file = FileAccessConfig {
            max_file_bytes: 1_048_576,
            ..base
        };
        assert!(verify_post_approval_write_caps(&small_file, 0, 100, 2_000_000).is_err());
    }

    #[test]
    fn write_approval_is_refused_when_another_modal_is_open() {
        let _lock = crate::own_ui::MODAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let guard = crate::own_ui::dialog_guard();
        assert!(crate::own_ui::modal_open());
        assert!(check_write_approval_allowed(crate::own_ui::modal_open()).is_err());
        drop(guard);
        assert!(check_write_approval_allowed(false).is_ok());
    }

    #[test]
    fn trailing_separators_are_stripped_preserving_roots() {
        assert_eq!(trim_grant_trailing_seps("/tmp/work/"), "/tmp/work");
        assert_eq!(trim_grant_trailing_seps("/tmp/work///"), "/tmp/work");
        assert_eq!(trim_grant_trailing_seps("/"), "/");
        assert_eq!(trim_grant_trailing_seps(r"C:\Work\\"), r"C:\Work");
        assert_eq!(trim_grant_trailing_seps(r"C:\"), r"C:\");
        assert_eq!(trim_grant_trailing_seps("C:/"), "C:/");
    }

    #[cfg(unix)]
    #[test]
    fn trailing_slash_and_ancestor_symlink_grants_are_rejected() {
        // Subcase 1: trailing slash on a symlinked grant root (POSIX lstat bypass).
        let base = temp_dir("a11-01-slash-ancestor");
        let outside = base.join("outside");
        let work = base.join("work");
        fs::create_dir_all(&outside).expect("outside dir");
        fs::write(outside.join("secret.txt"), "outside-data").expect("write secret");
        plant_link(&outside, &work);
        let grant_slash = format!("{}/", work.display());

        assert!(
            !grant_entry_allowed(&grant_slash, &[]),
            "trailing-slash symlink grant must be rejected on load"
        );
        let cfg = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            follow_symlinks: false,
            allowed_folders: vec![grant_slash.clone()],
            ..FileAccessConfig::default()
        };
        reset_rate_limit();
        let args = json!({"root": grant_slash, "path": "secret.txt"});
        let res = call_tool("fs_read_file", &args, &cfg);
        assert!(
            res.is_err(),
            "trailing-slash symlink grant must fail closed at runtime: {res:?}"
        );

        // Subcase 2: ancestor directory replaced by a symlink above the grant root.
        let parent = base.join("parent");
        let sub_work = parent.join("work");
        let other_work = base.join("other").join("work");
        fs::create_dir_all(&sub_work).expect("sub_work");
        fs::create_dir_all(&other_work).expect("other_work");
        fs::write(other_work.join("note.txt"), "ancestor-escape").expect("write note");
        let canon_sub = fs::canonicalize(&sub_work).expect("canon sub");
        let grant_ancestor = clean_display_path(&canon_sub);

        fs::remove_dir_all(&parent).expect("remove parent");
        plant_link(&base.join("other"), &parent);

        assert!(
            !grant_entry_allowed(&grant_ancestor, &[]),
            "ancestor-symlinked grant must be rejected on load"
        );
        let cfg2 = FileAccessConfig {
            level: FileAccessLevel::ReadOnly,
            follow_symlinks: false,
            allowed_folders: vec![grant_ancestor.clone()],
            ..FileAccessConfig::default()
        };
        reset_rate_limit();
        let args2 = json!({"root": grant_ancestor, "path": "note.txt"});
        let res2 = call_tool("fs_read_file", &args2, &cfg2);
        assert!(
            res2.is_err(),
            "ancestor-symlinked grant must fail closed at runtime: {res2:?}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn chunk_write_nofollow_refuses_symlink_and_allows_regular_file() {
        let base = safe_test_dir("chunk-nofollow");
        let regular = base.join("regular.txt");
        let mut f = open_chunk_write_nofollow(&regular).expect("open regular file");
        f.write_all(b"ok").expect("write regular file");
        drop(f);
        assert_eq!(fs::read(&regular).expect("read regular"), b"ok");

        #[cfg(unix)]
        {
            let target = base.join("outside.txt");
            let link = base.join("planted.txt");
            fs::write(&target, "secret").expect("write target");
            std::os::unix::fs::symlink(&target, &link).expect("plant symlink");
            assert!(
                open_chunk_write_nofollow(&link).is_err(),
                "O_NOFOLLOW must refuse symlink target on chunk write"
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reparse_tag_blocks_redirects_and_allows_cloud_placeholders() {
        assert!(is_redirecting_reparse_tag(0));
        assert!(is_redirecting_reparse_tag(0xA000_000C)); // IO_REPARSE_TAG_SYMLINK
        assert!(is_redirecting_reparse_tag(0xA000_0003)); // IO_REPARSE_TAG_MOUNT_POINT
        assert!(is_redirecting_reparse_tag(0x8000_001B)); // IO_REPARSE_TAG_APPEXECLINK
        assert!(is_redirecting_reparse_tag(0x2000_0001)); // generic name-surrogate
        assert!(!is_redirecting_reparse_tag(0x9000_001A)); // IO_REPARSE_TAG_CLOUD
        assert!(!is_redirecting_reparse_tag(0x9000_101A)); // OneDrive hydrated placeholder
        assert!(!is_redirecting_reparse_tag(0x9000_601A)); // OneDrive cloud variant
        assert!(!is_redirecting_reparse_tag(0x8000_0017)); // IO_REPARSE_TAG_WOF
    }
}
