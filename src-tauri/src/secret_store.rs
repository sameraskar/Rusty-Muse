//! Local store for secrets the shell must keep across restarts, such as the
//! MCP bearer token that the muse.ai connector is configured with.
//!
//! Each secret lives in `<dir>/<name>.secret`, written through
//! `util::write_atomically` (exclusive temp file, mode `0o600` on Unix).
//!
//! - Windows: the file holds the DPAPI (`CryptProtectData`, current user scope)
//!   encrypted bytes, so the plaintext never reaches the disk.
//! - Linux and other Unix systems: the file holds the UTF-8 secret in an
//!   owner-only (`0o600`) file. No keyring crate is used, which keeps the
//!   lockfile unchanged.
//!
//! Secret values are never logged, audited, or written to `config.json`.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB;

/// Name under which the MCP bearer token is stored.
pub const BEARER_SECRET: &str = "bridge-token";

fn secret_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.secret"))
}

/// Stores `secret` under `name` in `dir`, creating `dir` if it is missing.
pub fn save(dir: &Path, name: &str, secret: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let stored = protect(secret.as_bytes())?;
    crate::util::write_atomically(&secret_path(dir, name), &stored)
}

/// Reads the secret stored under `name` in `dir`. Returns `None` when the file
/// is missing, unreadable, cannot be decrypted or is not UTF-8. Only a single
/// trailing newline is removed.
pub fn load(dir: &Path, name: &str) -> Option<String> {
    let stored = std::fs::read(secret_path(dir, name)).ok()?;
    let plain = unprotect(&stored)?;
    let mut text = String::from_utf8(plain).ok()?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Some(text)
}

/// Removes the secret stored under `name` in `dir`, if any.
pub fn delete(dir: &Path, name: &str) {
    let _ = std::fs::remove_file(secret_path(dir, name));
}

/// Safe secret-store key for a Trusted chat capability token. Only ASCII
/// alphanumeric, `-`, and `_` characters are accepted so a hand-edited config
/// cannot escape the config directory.
pub fn trusted_chat_secret_name(id: &str) -> Option<String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(format!("trusted-chat-{trimmed}"))
}

pub fn save_trusted_chat_token(dir: &Path, id: &str, token: &str) -> std::io::Result<()> {
    let Some(name) = trusted_chat_secret_name(id) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid trusted chat id",
        ));
    };
    save(dir, &name, token)
}

pub fn load_trusted_chat_token(dir: &Path, id: &str) -> Option<String> {
    let name = trusted_chat_secret_name(id)?;
    load(dir, &name).filter(|t| !t.trim().is_empty())
}

pub fn delete_trusted_chat_token(dir: &Path, id: &str) {
    if let Some(name) = trusted_chat_secret_name(id) {
        delete(dir, &name);
    }
}

/// Deletes any `trusted-chat-<id>.secret` file in `dir` whose id is not kept
/// in `config.computer_use.trusted_chats` (for example after `config.json` is
/// lowered away from `trusted_chat` or edited by hand). Returns the number of
/// removed orphan files.
pub fn prune_orphaned_trusted_chat_secrets(dir: &Path, config: &crate::config::Config) -> usize {
    let kept_ids: std::collections::HashSet<&str> =
        if config.computer_use.level == crate::config::ComputerUseLevel::TrustedChat {
            config
                .computer_use
                .trusted_chats
                .iter()
                .map(|session| session.id.trim())
                .filter(|id| !id.is_empty())
                .collect()
        } else {
            std::collections::HashSet::new()
        };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        if !entry
            .file_type()
            .is_ok_and(|kind| kind.is_file() || kind.is_symlink())
        {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(id) = name
            .strip_prefix("trusted-chat-")
            .and_then(|rest| rest.strip_suffix(".secret"))
        else {
            continue;
        };
        if trusted_chat_secret_name(id).is_none() || kept_ids.contains(id) {
            continue;
        }
        delete_trusted_chat_token(dir, id);
        removed += 1;
    }
    if removed > 0 {
        log::warn!("removed {removed} orphaned trusted chat secret file(s)");
    }
    removed
}

/// Migrates any legacy plaintext Trusted chat tokens out of `config.json` into
/// `secret_store` (DPAPI on Windows, `0600` on Linux), hydrates sessions
/// whose `token` field was omitted on disk, and prunes orphaned
/// `trusted-chat-<id>.secret` files. Returns `(dropped_count, resave_config)`.
pub fn migrate_and_hydrate_trusted_chats(
    dir: &Path,
    config: &mut crate::config::Config,
) -> (usize, bool) {
    let mut dropped = 0usize;
    let mut resave = false;
    let mut kept = Vec::with_capacity(config.computer_use.trusted_chats.len());
    let mut to_delete = Vec::new();
    let in_trusted_chat = config.computer_use.level == crate::config::ComputerUseLevel::TrustedChat;

    for mut session in config.computer_use.trusted_chats.drain(..) {
        if !in_trusted_chat || trusted_chat_secret_name(&session.id).is_none() {
            to_delete.push(session.id);
            dropped += 1;
            continue;
        }
        if !session.token.trim().is_empty() {
            match save_trusted_chat_token(dir, &session.id, &session.token) {
                Ok(()) => {
                    resave = true;
                    kept.push(session);
                }
                Err(error) => {
                    log::warn!("could not migrate trusted chat token to secret store: {error}");
                    to_delete.push(session.id);
                    dropped += 1;
                }
            }
        } else if let Some(tok) = load_trusted_chat_token(dir, &session.id) {
            session.token = tok;
            kept.push(session);
        } else {
            to_delete.push(session.id);
            dropped += 1;
        }
    }
    for id in to_delete {
        delete_trusted_chat_token(dir, &id);
    }
    config.computer_use.trusted_chats = kept;
    let _ = prune_orphaned_trusted_chat_secrets(dir, config);
    (dropped, resave)
}

/// Returns true when a non-empty secret file exists under `name` in `dir`,
/// without reading or decrypting its contents (avoids per-snapshot DPAPI calls).
pub fn exists(dir: &Path, name: &str) -> bool {
    std::fs::metadata(secret_path(dir, name)).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// A bearer token is exactly 64 lowercase hex characters (256 bits).
fn is_valid_bearer(token: &str) -> bool {
    let lower_hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    token.len() == 64 && token.bytes().all(lower_hex)
}

/// Returns the stored MCP bearer token, creating and storing one if none exists
/// or the stored one is not valid. If the new token cannot be stored it is
/// still returned, so the server runs with a per-session token.
pub fn load_or_create_bearer(dir: &Path) -> Result<String, String> {
    if let Some(token) = load(dir, BEARER_SECRET) {
        if is_valid_bearer(&token) {
            return Ok(token);
        }
        log::warn!("stored MCP bearer token is not valid, creating a new one");
    }
    let token = crate::mcp_server::random_hex(32)?;
    if let Err(error) = save(dir, BEARER_SECRET, &token) {
        log::warn!("MCP bearer token is per session: {error}");
    }
    Ok(token)
}

/// Replaces the stored MCP bearer token with a fresh one and returns it.
pub fn rotate_bearer(dir: &Path) -> Result<String, String> {
    let token = crate::mcp_server::random_hex(32)?;
    if let Err(error) = save(dir, BEARER_SECRET, &token) {
        return Err(format!("cannot store MCP bearer token: {error}"));
    }
    Ok(token)
}

/// Encrypts `plain` with DPAPI for the current user.
#[cfg(windows)]
fn protect(plain: &[u8]) -> std::io::Result<Vec<u8>> {
    use windows::core::w;
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN};
    let Ok(len) = u32::try_from(plain.len()) else {
        return Err(std::io::Error::other("secret too large"));
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: plain.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: `input` points at `plain`, which outlives the call and is only
    // read. DPAPI allocates `output` with LocalAlloc; `take_blob` frees it.
    let result = unsafe {
        CryptProtectData(
            &input,
            w!("Rusty Muse secret"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if let Err(error) = result {
        return Err(std::io::Error::other(format!("DPAPI protect: {error}")));
    }
    // SAFETY: `output` was filled by a successful CryptProtectData call.
    Ok(unsafe { take_blob(output) })
}

/// Decrypts DPAPI data written by `protect`.
#[cfg(windows)]
fn unprotect(stored: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN};
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(stored.len()).ok()?,
        pbData: stored.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: `input` points at `stored`, which outlives the call and is only
    // read. DPAPI allocates `output` with LocalAlloc; `take_blob` frees it.
    let result = unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    result.ok()?;
    // SAFETY: `output` was filled by a successful CryptUnprotectData call.
    Some(unsafe { take_blob(output) })
}

/// Copies a DPAPI output blob and frees it with `LocalFree`.
///
/// # Safety
/// `blob.pbData` must be null or a LocalAlloc buffer of `blob.cbData` bytes.
#[cfg(windows)]
unsafe fn take_blob(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    if blob.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: guaranteed by the caller.
    let bytes = unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize) };
    let copy = bytes.to_vec();
    // SAFETY: the buffer came from LocalAlloc and is not used after this.
    let _ = unsafe { LocalFree(Some(HLOCAL(blob.pbData.cast()))) };
    copy
}

/// On Unix the secret is kept as UTF-8 in an owner-only file.
#[cfg(not(windows))]
fn protect(plain: &[u8]) -> std::io::Result<Vec<u8>> {
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
fn unprotect(stored: &[u8]) -> Option<Vec<u8>> {
    Some(stored.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(test_name: &str) -> Self {
            let name = format!("rusty-muse-secret-{}-{}", std::process::id(), test_name);
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn is_token(text: &str) -> bool {
        text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit())
    }

    #[test]
    fn bearer_token_survives_a_restart() {
        let dir = TempDir::new("bearer_token_survives_a_restart");
        let first = load_or_create_bearer(dir.path()).expect("first token");
        let second = load_or_create_bearer(dir.path()).expect("second token");
        assert!(is_token(&first), "token is 64 hex chars");
        assert_eq!(first, second, "token must survive a server restart");
    }

    #[test]
    fn rotation_replaces_the_token_and_the_old_one_is_rejected() {
        let dir = TempDir::new("rotation_replaces_the_token");
        let a = load_or_create_bearer(dir.path()).expect("token a");
        let b = rotate_bearer(dir.path()).expect("token b");
        let c = load_or_create_bearer(dir.path()).expect("token c");
        assert!(is_token(&b), "rotated token is 64 hex chars");
        assert_ne!(b, a, "rotation must change the token");
        assert_eq!(c, b, "the rotated token must be the one kept");
        let config = Config::default();
        let old = crate::mcp_server::authenticate_token(Some(&a), &c, &config, 0);
        assert!(old.is_err(), "old token must be rejected");
        let new = crate::mcp_server::authenticate_token(Some(&c), &c, &config, 0);
        assert!(new.is_ok(), "current token must be accepted");
    }

    #[test]
    fn stored_secret_is_not_plaintext_or_is_owner_only() {
        let dir = TempDir::new("stored_secret_is_not_plaintext");
        let secret = "secret-value-1234567890abcdef";
        save(dir.path(), "t", secret).expect("save secret");
        let files: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .expect("read temp dir")
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.is_file())
            .collect();
        assert!(!files.is_empty(), "save must write a file");
        #[cfg(windows)]
        for file in &files {
            let bytes = std::fs::read(file).expect("read stored file");
            let found = bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes());
            assert!(!found, "plaintext secret in {}", file.display());
        }
        #[cfg(unix)]
        for file in &files {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(file).expect("stat file");
            let mode = meta.permissions().mode();
            assert_eq!(mode & 0o077, 0, "{} is not owner-only", file.display());
        }
        assert_eq!(load(dir.path(), "t").as_deref(), Some(secret));
    }

    #[test]
    fn token_never_reaches_config_or_logs() {
        let dir = TempDir::new("token_never_reaches_config_or_logs");
        let token = load_or_create_bearer(dir.path()).expect("token");
        let config = Config::default();
        let defaults = serde_json::to_string(&config).expect("serialize");
        assert!(!defaults.contains(&token), "token in default config");
        let path = dir.path().join("config.json");
        crate::config::save(&path, &config).expect("save");
        let loaded = crate::config::load(&path);
        let loaded_json = serde_json::to_string(&loaded).expect("serialize");
        assert!(!loaded_json.contains(&token), "token in loaded config");
        let on_disk = std::fs::read_to_string(&path).expect("read config");
        assert!(!on_disk.contains(&token), "token in config file");
        let logged = crate::logging::redact(&format!("Authorization: Bearer {token}"));
        assert!(!logged.contains(&token), "log line leaks the token");
    }

    #[test]
    fn delete_removes_the_secret() {
        let dir = TempDir::new("delete_removes_the_secret");
        let secret = "secret-to-delete-0123456789";
        save(dir.path(), "t", secret).expect("save secret");
        assert!(load(dir.path(), "t").is_some(), "stored before delete");
        delete(dir.path(), "t");
        assert_eq!(load(dir.path(), "t"), None, "gone after delete");
    }

    #[test]
    fn invalid_stored_bearer_is_replaced_and_kept() {
        let dir = TempDir::new("invalid_stored_bearer_is_replaced");
        let bad = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";
        save(dir.path(), BEARER_SECRET, bad).expect("save bad token");
        let token = load_or_create_bearer(dir.path()).expect("token");
        assert_ne!(token, bad, "upper case hex is not a valid bearer");
        assert!(is_token(&token), "replacement is 64 hex chars");
        let stored = load(dir.path(), BEARER_SECRET);
        assert_eq!(stored.as_deref(), Some(token.as_str()), "stored");
    }

    #[test]
    fn load_removes_only_one_trailing_newline() {
        let dir = TempDir::new("load_removes_only_one_trailing_newline");
        save(dir.path(), "t", " value \n\n").expect("save secret");
        assert_eq!(load(dir.path(), "t").as_deref(), Some(" value \n"));
    }

    #[test]
    fn exists_checks_presence_without_decrypting() {
        let dir = TempDir::new("exists_checks_presence");
        assert!(!exists(dir.path(), "t"));
        std::fs::write(secret_path(dir.path(), "t"), b"").expect("write empty");
        assert!(!exists(dir.path(), "t"), "empty file does not count");
        save(dir.path(), "t", "stored-secret-value").expect("save secret");
        assert!(exists(dir.path(), "t"));
        delete(dir.path(), "t");
        assert!(!exists(dir.path(), "t"));
    }

    // beta.19: persistent bearer token stays identical across normal quit,
    // relaunch, and in-app update restart until explicit rotation or deletion.
    #[test]
    fn persistent_bearer_survives_restart_and_update_until_rotate_or_delete() {
        let dir = TempDir::new("persistent_bearer_survives_restart_and_update");
        let initial = load_or_create_bearer(dir.path()).expect("initial token");

        // Normal quit and relaunch reloads the exact same bearer token.
        let after_relaunch = load_or_create_bearer(dir.path()).expect("after relaunch");
        assert_eq!(after_relaunch, initial);

        // Simulated update restart clears only tunnel_reconnect_pending; bearer stays unchanged.
        let mut cfg = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.19".to_string()),
            ..Config::default()
        };
        let _ = crate::reconnect_ui::prepare_config(&mut cfg);
        assert!(cfg.tunnel_enabled);
        let after_update = load_or_create_bearer(dir.path()).expect("after update");
        assert_eq!(after_update, initial);

        // Explicit rotation replaces it and rejects the previous token.
        let rotated = rotate_bearer(dir.path()).expect("rotated token");
        assert_ne!(rotated, initial);
        let old = crate::mcp_server::authenticate_token(Some(&initial), &rotated, &cfg, 0);
        assert!(old.is_err(), "old token must be rejected after rotation");
        let new = crate::mcp_server::authenticate_token(Some(&rotated), &rotated, &cfg, 0);
        assert!(new.is_ok(), "new token must be accepted after rotation");
    }

    #[test]
    fn trusted_chat_tokens_migrate_into_secret_store_and_drop_if_unreadable() {
        let dir = TempDir::new("trusted_chat_migration");
        let cfg_path = dir.path().join("config.json");
        let legacy_tok = "legacy-plaintext-side-chat-token-0123456789abcdef";
        let mut cfg = Config::default();
        cfg.computer_use.level = crate::config::ComputerUseLevel::TrustedChat;
        cfg.computer_use
            .trusted_chats
            .push(crate::config::TrustedChatSession {
                id: "chat-abc123".to_string(),
                label: "Side".to_string(),
                token: legacy_tok.to_string(),
                expiry: crate::config::TrustedExpiry::Forever,
                created_at_epoch: 100,
                expires_at_epoch: None,
            });

        // Simulate legacy plaintext JSON on disk.
        std::fs::write(
            &cfg_path,
            serde_json::to_string_pretty(&cfg).expect("serialize legacy"),
        )
        .expect("write legacy config");
        let mut loaded = crate::config::load(&cfg_path);
        let (dropped, resave) = migrate_and_hydrate_trusted_chats(dir.path(), &mut loaded);
        assert_eq!(dropped, 0);
        assert!(resave);
        assert_eq!(loaded.computer_use.trusted_chats[0].token, legacy_tok);

        // Re-save strips plaintext token from config.json.
        crate::config::save(&cfg_path, &loaded).expect("resave redacted config");
        let on_disk = std::fs::read_to_string(&cfg_path).expect("read config");
        assert!(
            !on_disk.contains(legacy_tok),
            "config.json must not hold trusted chat token in plaintext after migration"
        );

        // Reload hydrates token from secret_store.
        let mut reloaded = crate::config::load(&cfg_path);
        assert_eq!(reloaded.computer_use.trusted_chats.len(), 1);
        assert!(reloaded.computer_use.trusted_chats[0].token.is_empty());
        let (dropped2, resave2) = migrate_and_hydrate_trusted_chats(dir.path(), &mut reloaded);
        assert_eq!(dropped2, 0);
        assert!(!resave2);
        assert_eq!(reloaded.computer_use.trusted_chats[0].token, legacy_tok);

        // Deleting or corrupting the secret drops the session fail-closed.
        delete_trusted_chat_token(dir.path(), "chat-abc123");
        let mut missing = crate::config::load(&cfg_path);
        let (dropped3, _) = migrate_and_hydrate_trusted_chats(dir.path(), &mut missing);
        assert_eq!(dropped3, 1);
        assert!(missing.computer_use.trusted_chats.is_empty());

        // Path-traversal id rejected.
        assert!(trusted_chat_secret_name("../bridge-token").is_none());
    }

    #[test]
    fn config_level_downgrade_and_orphans_delete_trusted_chat_secret_files() {
        let dir = TempDir::new("trusted_chat_orphan_prune");
        let cfg_path = dir.path().join("config.json");
        save(dir.path(), BEARER_SECRET, &"a".repeat(64)).expect("save bearer");
        save_trusted_chat_token(dir.path(), "keep-1", "tok-keep-1").expect("save keep-1");
        save_trusted_chat_token(dir.path(), "orphan-2", "tok-orphan-2").expect("save orphan-2");

        // While in trusted_chat with only keep-1 in config, orphan-2 is pruned
        // and keep-1 plus bridge-token remain untouched.
        let mut active_cfg = Config::default();
        active_cfg.computer_use.level = crate::config::ComputerUseLevel::TrustedChat;
        active_cfg
            .computer_use
            .trusted_chats
            .push(crate::config::TrustedChatSession {
                id: "keep-1".to_string(),
                label: "Keep".to_string(),
                token: String::new(),
                expiry: crate::config::TrustedExpiry::Forever,
                created_at_epoch: 100,
                expires_at_epoch: None,
            });
        crate::config::save(&cfg_path, &active_cfg).expect("save active");
        let mut loaded_active = crate::config::load(&cfg_path);
        let (dropped, _) = migrate_and_hydrate_trusted_chats(dir.path(), &mut loaded_active);
        assert_eq!(dropped, 0);
        assert_eq!(loaded_active.computer_use.trusted_chats.len(), 1);
        assert_eq!(
            loaded_active.computer_use.trusted_chats[0].token,
            "tok-keep-1"
        );
        assert!(exists(dir.path(), "trusted-chat-keep-1"));
        assert!(!exists(dir.path(), "trusted-chat-orphan-2"));
        assert!(exists(dir.path(), BEARER_SECRET));

        // Lowering level in config.json clears entries in config::load() before
        // migration runs; migrate_and_hydrate_trusted_chats must still delete
        // trusted-chat-keep-1.secret from disk.
        let mut lowered = active_cfg;
        lowered.computer_use.level = crate::config::ComputerUseLevel::Off;
        std::fs::write(
            &cfg_path,
            serde_json::to_string_pretty(&lowered).expect("serialize lowered"),
        )
        .expect("write lowered");
        let mut loaded_lowered = crate::config::load(&cfg_path);
        assert!(loaded_lowered.computer_use.trusted_chats.is_empty());
        let (dropped2, _) = migrate_and_hydrate_trusted_chats(dir.path(), &mut loaded_lowered);
        assert_eq!(dropped2, 0);
        assert!(!exists(dir.path(), "trusted-chat-keep-1"));
        assert!(exists(dir.path(), BEARER_SECRET));
    }
}
