//! Local store for secrets the shell must keep across restarts, such as the
//! MCP bearer token that the muse.ai connector is configured with.
//!
//! This is the beta.17 behaviour placeholder: nothing is persisted yet, so the
//! bearer token is still regenerated on every server start.

use std::path::Path;

/// Name under which the MCP bearer token is stored.
#[cfg_attr(not(test), allow(dead_code))]
pub const BEARER_SECRET: &str = "bridge-token";

/// Stores `secret` under `name` in `dir`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn save(_dir: &Path, _name: &str, _secret: &str) -> std::io::Result<()> {
    Ok(())
}

/// Reads the secret stored under `name` in `dir`, if any.
#[cfg_attr(not(test), allow(dead_code))]
pub fn load(_dir: &Path, _name: &str) -> Option<String> {
    None
}

/// Removes the secret stored under `name` in `dir`, if any.
#[cfg_attr(not(test), allow(dead_code))]
pub fn delete(_dir: &Path, _name: &str) {}

/// Returns the stored MCP bearer token, creating and storing one if none exists.
pub fn load_or_create_bearer(_dir: &Path) -> Result<String, String> {
    crate::mcp_server::random_hex(32)
}

/// Replaces the stored MCP bearer token with a fresh one and returns it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn rotate_bearer(_dir: &Path) -> Result<String, String> {
    crate::mcp_server::random_hex(32)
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
}
