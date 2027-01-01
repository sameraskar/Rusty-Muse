//! Client for the Rusty Muse cloud provisioning service (`provision.inventads.com`).
//!
//! Issues each install an idempotent Cloudflare named tunnel and subdomain
//! (`u-xxxxxxxxxxxx.inventads.com`) keyed by a persistent per-install UUID
//! (`config.install_id`).
//!
//! Security model:
//! - Never auto-runs; only invoked after explicit user action in Rusty Options.
//! - Passes `X-Invite-Code` and the JSON body to `curl --config -` over stdin
//!   only (never argv, temp files, or logs).
//! - Always sets `User-Agent: RustyMuse/<version>` so Cloudflare proxied routes
//!   accept the request.
//! - Stores the returned tunnel token only in `tunnel-token.secret` (Windows
//!   DPAPI, Linux mode `0600`), never in `config.json`, logs, audit log, or UI.
//! - Retries at most once with the same `install_id` on a dropped connection or
//!   timeout, returning plain-word user errors with zero raw status codes/JSON.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::config::Config;

pub const PROVISION_ENDPOINT: &str = "https://provision.inventads.com/v1/provision";
pub const PROVISION_HOST_SUFFIX: &str = ".inventads.com";
const USER_AGENT_PREFIX: &str = "RustyMuse";

/// Returns true only for subdomains strictly beneath `.inventads.com`.
pub fn is_provisioned_hostname(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower.ends_with(PROVISION_HOST_SUFFIX) && lower.len() > PROVISION_HOST_SUFFIX.len()
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Validated response returned by `POST /v1/provision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionedEndpoint {
    pub hostname: String,
    pub tunnel_token: String,
    pub existing: bool,
}

/// Low-level transport outcome before response parsing and single retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportOutcome {
    Response { status: u16, body: String },
    ConnectionDropped,
    Unreachable,
}

/// High-level provisioning error mapped strictly to plain-word copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionError {
    WrongAccessCode,
    Unreachable,
    ProvisionFailed,
}

impl ProvisionError {
    /// User-facing explanation in plain words (never raw HTTP status or JSON).
    pub fn user_message(self) -> &'static str {
        match self {
            Self::WrongAccessCode => "That access code did not work. Check the code and try again.",
            Self::Unreachable => {
                "Could not reach the cloud service right now. Check your internet connection and \
                 try again, or use the private quick connection instead."
            }
            Self::ProvisionFailed => {
                "Cloud setup did not finish. Please try again in a moment, or use the private \
                 quick connection instead."
            }
        }
    }
}

/// Builds the required named `User-Agent` header (`RustyMuse/<version>`).
pub fn user_agent(version: &str) -> String {
    format!("{USER_AGENT_PREFIX}/{version}")
}

/// True when `raw` is a canonical lowercase UUID (`8-4-4-4-12` hex digits).
pub fn is_valid_install_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if *b != b'-' {
                return false;
            }
        } else if !matches!(*b, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    true
}

/// Generates a random RFC 4122 UUID v4 using the OS CSPRNG.
pub fn generate_install_id() -> Result<String, String> {
    let hex = crate::mcp_server::random_hex(16)?;
    let mut chars: Vec<char> = hex.chars().collect();
    if chars.len() != 32 {
        return Err("could not generate install identifier".to_string());
    }
    // RFC 4122 version 4 nibble and variant 10xx nibble.
    chars[12] = '4';
    let variant_nibble = chars[16].to_digit(16).unwrap_or(0);
    let variant_char = std::char::from_digit((variant_nibble & 0x3) | 0x8, 16).unwrap_or('8');
    chars[16] = variant_char;
    let s: String = chars.into_iter().collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &s[0..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..32]
    ))
}

/// Returns the existing valid `install_id` in `config` or generates and stores
/// one once. Never regenerates an existing valid identifier.
pub fn ensure_install_id(config: &mut Config) -> Result<String, String> {
    if let Some(existing) = config.install_id.as_deref() {
        let lower = existing.trim().to_ascii_lowercase();
        if is_valid_install_id(&lower) {
            config.install_id = Some(lower.clone());
            return Ok(lower);
        }
    }
    let fresh = generate_install_id()?;
    config.install_id = Some(fresh.clone());
    Ok(fresh)
}

#[derive(Deserialize)]
struct RawProvisionResponse {
    hostname: Option<String>,
    tunnel_token: Option<String>,
    #[serde(default)]
    existing: bool,
}

/// Maps HTTP status + body to a validated endpoint or plain-word error.
pub fn parse_provision_response(
    status: u16,
    body: &str,
) -> Result<ProvisionedEndpoint, ProvisionError> {
    match status {
        200 => {
            let parsed: RawProvisionResponse =
                serde_json::from_str(body).map_err(|_| ProvisionError::ProvisionFailed)?;
            let raw_host = parsed.hostname.ok_or(ProvisionError::ProvisionFailed)?;
            let raw_token = parsed.tunnel_token.ok_or(ProvisionError::ProvisionFailed)?;
            let hostname = crate::tunnel::validate_hostname(&raw_host)
                .map_err(|_| ProvisionError::ProvisionFailed)?;
            if !is_provisioned_hostname(&hostname) {
                return Err(ProvisionError::ProvisionFailed);
            }
            let tunnel_token = raw_token.trim().to_string();
            crate::tunnel::validate_tunnel_token(&tunnel_token)
                .map_err(|_| ProvisionError::ProvisionFailed)?;
            Ok(ProvisionedEndpoint {
                hostname,
                tunnel_token,
                existing: parsed.existing,
            })
        }
        401 | 403 => Err(ProvisionError::WrongAccessCode),
        _ => Err(ProvisionError::ProvisionFailed),
    }
}

/// Classifies non-zero `curl` exit codes into retriable dropped connections vs
/// unreachable network errors.
pub fn classify_curl_exit(code: i32) -> TransportOutcome {
    match code {
        18 | 28 | 52 | 55 | 56 => TransportOutcome::ConnectionDropped,
        _ => TransportOutcome::Unreachable,
    }
}

/// Executes the idempotent provisioning request with at most one retry using
/// the exact same `install_id` when the connection drops or times out.
pub fn provision_with_retry(
    install_id: &str,
    invite_code: &str,
    mut send: impl FnMut(&str, &str) -> TransportOutcome,
) -> Result<ProvisionedEndpoint, ProvisionError> {
    let id = install_id.trim().to_ascii_lowercase();
    if !is_valid_install_id(&id) {
        return Err(ProvisionError::ProvisionFailed);
    }
    let code = invite_code.trim();
    if code.is_empty() {
        return Err(ProvisionError::WrongAccessCode);
    }

    match send(&id, code) {
        TransportOutcome::Response { status, body } => parse_provision_response(status, &body),
        TransportOutcome::Unreachable => Err(ProvisionError::Unreachable),
        TransportOutcome::ConnectionDropped => {
            log::info!("cloud provisioning connection dropped; retrying once with same install_id");
            match send(&id, code) {
                TransportOutcome::Response { status, body } => {
                    parse_provision_response(status, &body)
                }
                TransportOutcome::ConnectionDropped | TransportOutcome::Unreachable => {
                    Err(ProvisionError::Unreachable)
                }
            }
        }
    }
}

/// Builds a `curl --config -` stdin payload so `X-Invite-Code` never appears
/// in process argv or temporary files.
pub fn build_curl_config(url: &str, version: &str, install_id: &str, invite_code: &str) -> String {
    let safe = |raw: &str| raw.replace(['"', '\\', '\r', '\n'], "");
    let safe_url = safe(url);
    let safe_ua = safe(&user_agent(version));
    let safe_code = safe(invite_code.trim());
    let safe_id = safe(install_id.trim());
    format!(
        "url = \"{safe_url}\"\n\
         request = \"POST\"\n\
         user-agent = \"{safe_ua}\"\n\
         header = \"Content-Type: application/json\"\n\
         header = \"X-Invite-Code: {safe_code}\"\n\
         data = \"{{\\\"install_id\\\":\\\"{safe_id}\\\"}}\"\n"
    )
}

fn configure_hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn send_via_curl(
    url: &str,
    version: &str,
    install_id: &str,
    invite_code: &str,
) -> TransportOutcome {
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "--silent",
        "--show-error",
        "--connect-timeout",
        "15",
        "--max-time",
        "30",
        "--write-out",
        "\n%{http_code}",
        "--config",
        "-",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_hidden(&mut cmd);

    let Ok(mut child) = cmd.spawn() else {
        log::warn!("cloud provisioning could not launch {curl_bin}");
        return TransportOutcome::Unreachable;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let cfg_text = build_curl_config(url, version, install_id, invite_code);
        if stdin.write_all(cfg_text.as_bytes()).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return TransportOutcome::Unreachable;
        }
    }
    let Ok(output) = child.wait_with_output() else {
        return TransportOutcome::Unreachable;
    };
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        log::warn!("cloud provisioning transport failed (curl exit {code})");
        return classify_curl_exit(code);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (resp_body, code_str) = match text.rsplit_once('\n') {
        Some((b, c)) => (b, c.trim()),
        None => ("", text.trim()),
    };
    let status = code_str.parse::<u16>().unwrap_or(0);
    if status == 0 {
        return TransportOutcome::ConnectionDropped;
    }
    TransportOutcome::Response {
        status,
        body: resp_body.to_string(),
    }
}

/// Calls the live provisioning endpoint with a single retry on dropped
/// connection or timeout.
pub fn send_provision_request(
    install_id: &str,
    invite_code: &str,
) -> Result<ProvisionedEndpoint, ProvisionError> {
    let version = env!("CARGO_PKG_VERSION");
    provision_with_retry(install_id, invite_code, |id, code| {
        send_via_curl(PROVISION_ENDPOINT, version, id, code)
    })
}

/// Persists the returned tunnel token into `tunnel-token.secret` (DPAPI on
/// Windows, mode `0600` on Linux) and records the hostname + provisioned flag
/// on `config`. Never logs or returns the tunnel token.
pub fn apply_provisioned_endpoint(
    dir: &Path,
    config: &mut Config,
    provisioned: &ProvisionedEndpoint,
) -> Result<(), String> {
    let host = crate::tunnel::validate_hostname(&provisioned.hostname)?;
    if !is_provisioned_hostname(&host) {
        return Err("Cloud setup returned an unexpected hostname.".to_string());
    }
    crate::tunnel::validate_tunnel_token(&provisioned.tunnel_token)?;
    crate::secret_store::save(dir, crate::tunnel::TUNNEL_SECRET, &provisioned.tunnel_token)
        .map_err(|e| format!("Could not store the connection secret: {e}"))?;
    config.tunnel_hostname = Some(host);
    config.tunnel_provisioned = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let folder = format!("rusty-muse-provision-{}-{name}", std::process::id());
            let dir = std::env::temp_dir().join(folder);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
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

    const SAMPLE_TOKEN: &str = "eyJhIjoiYWNjdCIsInQiOiJ0dW5uZWwtdXVpZCIsInMiOiJzZWNyZXQifQ==";

    #[test]
    fn generate_and_ensure_install_id_is_uuid_v4_and_never_regenerates() {
        let mut cfg = Config::default();
        assert_eq!(cfg.install_id, None);
        let first = ensure_install_id(&mut cfg).expect("generate install_id");
        assert!(is_valid_install_id(&first), "valid UUID v4: {first}");
        assert_eq!(first.as_bytes()[14], b'4', "UUID v4 version nibble");
        assert!(
            matches!(first.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
            "RFC 4122 variant nibble"
        );
        let second = ensure_install_id(&mut cfg).expect("reuse install_id");
        assert_eq!(second, first, "install_id must never regenerate");

        // Clearing stable endpoint keeps install_id intact.
        cfg.tunnel_hostname = None;
        cfg.tunnel_provisioned = false;
        assert_eq!(ensure_install_id(&mut cfg).expect("still same"), first);
    }

    #[test]
    fn provision_success_and_idempotent_existing_response_store_hostname_and_secret() {
        let dir = TempDir::new("success-and-existing");
        let mut cfg = Config::default();
        let id = ensure_install_id(&mut cfg).expect("install_id");

        let body_new = format!(
            r#"{{"hostname":"u-a1b2c3d4e5f6.inventads.com","tunnel_token":"{SAMPLE_TOKEN}","existing":false}}"#
        );
        let first = provision_with_retry(&id, "beta-code", |sent_id, sent_code| {
            assert_eq!(sent_id, id);
            assert_eq!(sent_code, "beta-code");
            TransportOutcome::Response {
                status: 200,
                body: body_new.clone(),
            }
        })
        .expect("provision succeeds");
        assert_eq!(first.hostname, "u-a1b2c3d4e5f6.inventads.com");
        assert!(!first.existing);

        apply_provisioned_endpoint(dir.path(), &mut cfg, &first).expect("store endpoint");
        assert_eq!(
            cfg.tunnel_hostname.as_deref(),
            Some("u-a1b2c3d4e5f6.inventads.com")
        );
        assert!(cfg.tunnel_provisioned);
        assert_eq!(
            crate::secret_store::load(dir.path(), crate::tunnel::TUNNEL_SECRET).as_deref(),
            Some(SAMPLE_TOKEN)
        );
        let cfg_path = dir.path().join("config.json");
        crate::config::save(&cfg_path, &cfg).expect("save config");
        let on_disk = std::fs::read_to_string(&cfg_path).expect("read config");
        assert!(
            !on_disk.contains(SAMPLE_TOKEN),
            "token never in config.json"
        );
        assert!(on_disk.contains(&id), "install_id persisted in config.json");

        // Idempotent repeat returns existing=true and same hostname.
        let body_existing = format!(
            r#"{{"hostname":"u-a1b2c3d4e5f6.inventads.com","tunnel_token":"{SAMPLE_TOKEN}","existing":true}}"#
        );
        let repeat = provision_with_retry(&id, "beta-code", |_, _| TransportOutcome::Response {
            status: 200,
            body: body_existing.clone(),
        })
        .expect("idempotent repeat succeeds");
        assert!(repeat.existing);
        assert_eq!(repeat.hostname, first.hostname);
    }

    #[test]
    fn dropped_connection_retries_exactly_once_with_same_install_id() {
        let id = generate_install_id().expect("id");
        let mut seen_ids = Vec::new();
        let body = format!(
            r#"{{"hostname":"u-deadbeefcafe.inventads.com","tunnel_token":"{SAMPLE_TOKEN}","existing":true}}"#
        );
        let ok = provision_with_retry(&id, "early-access", |sent_id, _| {
            seen_ids.push(sent_id.to_string());
            if seen_ids.len() == 1 {
                TransportOutcome::ConnectionDropped
            } else {
                TransportOutcome::Response {
                    status: 200,
                    body: body.clone(),
                }
            }
        })
        .expect("second attempt after drop must succeed");
        assert_eq!(seen_ids.len(), 2, "must retry exactly once");
        assert_eq!(seen_ids[0], id);
        assert_eq!(seen_ids[1], id);
        assert_eq!(ok.hostname, "u-deadbeefcafe.inventads.com");

        // Two consecutive drops fail cleanly without a third attempt.
        let mut attempts = 0usize;
        let err = provision_with_retry(&id, "early-access", |_, _| {
            attempts += 1;
            TransportOutcome::ConnectionDropped
        })
        .unwrap_err();
        assert_eq!(attempts, 2, "never retry more than once");
        assert_eq!(err, ProvisionError::Unreachable);
    }

    #[test]
    fn wrong_access_code_and_server_errors_return_plain_words_without_status_or_json() {
        let id = generate_install_id().expect("id");
        let wrong = provision_with_retry(&id, "wrong", |_, _| TransportOutcome::Response {
            status: 403,
            body: r#"{"error":"invite required"}"#.to_string(),
        })
        .unwrap_err();
        assert_eq!(wrong, ProvisionError::WrongAccessCode);

        let empty = provision_with_retry(&id, "   ", |_, _| {
            panic!("empty access code must not send network request");
        })
        .unwrap_err();
        assert_eq!(empty, ProvisionError::WrongAccessCode);

        let bad_req = provision_with_retry(&id, "ok", |_, _| TransportOutcome::Response {
            status: 400,
            body: r#"{"error":"bad install_id"}"#.to_string(),
        })
        .unwrap_err();
        assert_eq!(bad_req, ProvisionError::ProvisionFailed);

        let bad_gw = provision_with_retry(&id, "ok", |_, _| TransportOutcome::Response {
            status: 502,
            body: r#"{"error":"upstream failed"}"#.to_string(),
        })
        .unwrap_err();
        assert_eq!(bad_gw, ProvisionError::ProvisionFailed);

        for err in [
            ProvisionError::WrongAccessCode,
            ProvisionError::Unreachable,
            ProvisionError::ProvisionFailed,
        ] {
            let msg = err.user_message();
            assert!(!msg.contains("403") && !msg.contains("400") && !msg.contains("502"));
            assert!(!msg.contains('{') && !msg.contains("invite required"));
            assert!(!msg.contains('\u{2014}'));
        }
        let wrong_msg = ProvisionError::WrongAccessCode
            .user_message()
            .to_ascii_lowercase();
        assert!(wrong_msg.contains("access code"));
        let unreach_msg = ProvisionError::Unreachable
            .user_message()
            .to_ascii_lowercase();
        assert!(unreach_msg.contains("quick connection"));
    }

    #[test]
    fn curl_config_sets_named_user_agent_and_passes_invite_code_via_stdin() {
        let id = "11111111-2222-4333-8444-555555555555";
        let cfg = build_curl_config(PROVISION_ENDPOINT, "1.2.0-beta.20", id, "code-123\r\n");
        assert!(cfg.contains("url = \"https://provision.inventads.com/v1/provision\""));
        assert!(cfg.contains("user-agent = \"RustyMuse/1.2.0-beta.20\""));
        assert!(cfg.contains("header = \"X-Invite-Code: code-123\""));
        assert!(cfg.contains(id));
        assert!(!cfg.contains('\r'));
    }

    #[test]
    fn parse_provision_response_pins_inventads_suffix_and_rejects_ipv4() {
        for bad in [
            "evil.example.com",
            "inventads.com",
            "myinventads.com",
            "127.0.0.1",
            "169.254.169.254",
        ] {
            let body = format!(
                r#"{{"hostname":"{bad}","tunnel_token":"{SAMPLE_TOKEN}","existing":false}}"#
            );
            assert_eq!(
                parse_provision_response(200, &body),
                Err(ProvisionError::ProvisionFailed),
                "unexpected hostname {bad} must be rejected"
            );
        }
        let good = format!(
            r#"{{"hostname":"u-123456789abc.inventads.com","tunnel_token":"{SAMPLE_TOKEN}","existing":false}}"#
        );
        assert!(parse_provision_response(200, &good).is_ok());
    }
}
