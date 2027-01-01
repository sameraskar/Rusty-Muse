use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const MIN_THRESHOLD_MINUTES: u32 = 1;
pub const MAX_THRESHOLD_MINUTES: u32 = 1440;
pub const DEFAULT_THRESHOLD_MINUTES: u32 = 30;

/// Page zoom. The tray menu and the in-window Ctrl keys move through
/// `crate::zoom::STEPS`, which this range has to keep inside.
pub const MIN_ZOOM_FACTOR: f64 = 0.5;
pub const MAX_ZOOM_FACTOR: f64 = 3.0;
pub const DEFAULT_ZOOM_FACTOR: f64 = 1.0;

pub const MIN_WINDOW_WIDTH: u32 = 900;
pub const MIN_WINDOW_HEIGHT: u32 = 600;
pub const DEFAULT_WINDOW_WIDTH: u32 = 1400;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 900;

pub const DEFAULT_MCP_PORT: u16 = 38451;
pub const MIN_MCP_PORT: u16 = 1024;
pub const MAX_MCP_PORT: u16 = 65535;

pub const DEFAULT_MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
pub const MIN_MAX_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
pub const DEFAULT_MAX_CHUNK_BYTES: usize = 5 * 1024 * 1024;
pub const MIN_MAX_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_MAX_CHUNK_BYTES: usize = 5 * 1024 * 1024;

/// Default approval behavior for file writes once the user enables read+write.
/// Defaults to `Allow` (maximum); users can switch to `Ask` in Rusty Options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDefault {
    #[default]
    Allow,
    Ask,
}

/// Optional local file access level. Disabled by default; never prompts on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FileAccessLevel {
    #[default]
    Off,
    ReadOnly,
    ReadWriteAsk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileAccessConfig {
    pub level: FileAccessLevel,
    pub allowed_folders: Vec<String>,
    pub approval_default: ApprovalDefault,
    pub show_dotfiles: bool,
    pub follow_symlinks: bool,
    pub chunked_transfer: bool,
    pub max_file_bytes: usize,
    pub max_chunk_bytes: usize,
}

impl Default for FileAccessConfig {
    fn default() -> Self {
        Self {
            level: FileAccessLevel::Off,
            allowed_folders: Vec::new(),
            approval_default: ApprovalDefault::Allow,
            show_dotfiles: true,
            follow_symlinks: true,
            chunked_transfer: true,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
        }
    }
}

pub const TRUST_COOLDOWN_SECS: u64 = 30 * 60;

/// Optional local computer use level. Disabled by default; never prompts on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComputerUseLevel {
    #[default]
    Off,
    ObserveOnly,
    AskEveryAction,
    TrustedAllowlist,
    TrustedChat,
}

/// Expiry duration for Trusted chat sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrustedExpiry {
    #[default]
    #[serde(rename = "30m")]
    Minutes30,
    #[serde(rename = "2h")]
    Hours2,
    #[serde(rename = "forever")]
    Forever,
}

impl TrustedExpiry {
    pub fn duration_secs(self) -> Option<u64> {
        match self {
            Self::Minutes30 => Some(30 * 60),
            Self::Hours2 => Some(2 * 60 * 60),
            Self::Forever => None,
        }
    }
}

/// Policy for elevated (Administrator/root) windows and commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ElevatedPolicy {
    #[default]
    Ask,
    AlwaysAllow,
    AlwaysRefuse,
}

/// A named per-chat capability token granting Trusted chat access separately
/// from the main MCP bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedChatSession {
    pub id: String,
    pub label: String,
    pub token: String,
    pub expiry: TrustedExpiry,
    pub created_at_epoch: u64,
    pub expires_at_epoch: Option<u64>,
}

/// Current Unix timestamp in seconds.
pub fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Sets the computer use level and recomputes the general Trusted chat expiry.
/// Returns the number of capability tokens revoked by the transition.
pub fn apply_computer_use_level(
    cfg: &mut ComputerUseConfig,
    new: ComputerUseLevel,
    now: u64,
) -> usize {
    let previous = cfg.level;
    cfg.level = new;
    if new == ComputerUseLevel::TrustedChat {
        cfg.trusted_expires_at = cfg
            .trusted_expiry
            .duration_secs()
            .map(|secs| now.saturating_add(secs));
    } else {
        cfg.trusted_expires_at = None;
    }
    if previous == ComputerUseLevel::TrustedChat && new != ComputerUseLevel::TrustedChat {
        let revoked = cfg.trusted_chats.len();
        cfg.trusted_chats.clear();
        return revoked;
    }
    0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComputerUseConfig {
    pub level: ComputerUseLevel,
    pub allowed_apps: Vec<String>,
    /// User-configured app denylist. Defaults to empty; no invented automatic
    /// denylist is shipped because no official Meta Muse desktop app denylist
    /// is documented.
    pub denied_apps: Vec<String>,
    pub elevated_policy: ElevatedPolicy,
    pub trusted_expiry: TrustedExpiry,
    pub trusted_expires_at: Option<u64>,
    pub trusted_chats: Vec<TrustedChatSession>,
    pub trust_cooldown_until: Option<u64>,
}

impl Default for ComputerUseConfig {
    fn default() -> Self {
        Self {
            level: ComputerUseLevel::Off,
            allowed_apps: Vec::new(),
            denied_apps: Vec::new(),
            elevated_policy: ElevatedPolicy::Ask,
            trusted_expiry: TrustedExpiry::Minutes30,
            trusted_expires_at: None,
            trusted_chats: Vec::new(),
            trust_cooldown_until: None,
        }
    }
}

/// Release channel for the updater (F-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Beta,
}

/// Default channel derived from the compiled package version: prerelease
/// beta builds track `beta`, stable builds track `stable`.
pub fn default_update_channel(version: &str) -> UpdateChannel {
    if version.contains("-beta.") {
        UpdateChannel::Beta
    } else {
        UpdateChannel::Stable
    }
}

/// Everything Rusty Muse remembers between runs. Written as one hand editable JSON file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub window: WindowState,
    pub hidden_threshold_minutes: u32,
    pub gpu_acceleration: bool,
    /// Whether a window left hidden may be destroyed once the threshold has
    /// passed. Off for every install, including an upgrade: 1.1.3 cleared the
    /// choice 1.1.2 carried over from the retired "Keep ready" switch, once, so
    /// a hidden draft and its attachments survive until the user asks for the
    /// memory back by ticking Enable destroy.
    pub destroy_enabled: bool,
    /// Set once the 1.1.3 default has been applied to this file. A file written
    /// before 1.1.3 carries no key, so it loads as false and the one time reset
    /// runs on it; the next save writes true, and from then on a tick in the
    /// tray is the user's own and is never reset again.
    #[serde(default)]
    pub destroy_default_applied: bool,
    /// The retired 1.1.x switch. Read on load, never written back.
    #[serde(default, skip_serializing, rename = "keep_ready")]
    pub legacy_keep_ready: Option<bool>,
    pub start_with_windows: bool,
    pub first_hide_notice_shown: bool,
    /// Show the small completion dialog when a download finishes. On by
    /// default: Windows can refuse a toast, and this dialog cannot be refused.
    pub download_complete_dialog: bool,
    /// Page zoom as a factor, not a percentage. 1.0 is the page as muse.ai
    /// draws it. Kept across destroy and recreate, and across restarts.
    pub zoom_factor: f64,
    /// Automatic update checks. On by default; the tray can turn them off.
    pub update_check_enabled: bool,
    /// UTC timestamp of the last successful check, set by the shell.
    pub last_update_check: Option<String>,
    /// UTC timestamp of the last failed automatic check. It holds the next
    /// automatic try back for six hours and clears on the next success.
    pub last_update_failure: Option<String>,
    /// Version the user answered Later on. Manual checks still show it.
    pub dismissed_version: Option<String>,
    /// UTC epoch seconds of that Later answer.
    pub dismissed_at: Option<String>,
    /// Update channel override (`stable` or `beta`). When `None`, derived from
    /// the compiled version (`-beta.` builds default to `beta`).
    #[serde(default)]
    pub update_channel: Option<UpdateChannel>,
    /// Localhost port used only when file access or computer use is enabled.
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    /// Optional scoped local file access settings (disabled by default).
    #[serde(default)]
    pub file_access: FileAccessConfig,
    /// Optional local computer use settings (disabled by default).
    #[serde(default)]
    pub computer_use: ComputerUseConfig,
    /// Optional built-in Cloudflare quick tunnel (disabled by default).
    #[serde(default)]
    pub tunnel_enabled: bool,
    /// Version whose install stopped an active tunnel. Shows the reconnect
    /// popup once at the next launch, then clears (A-11, Req 6.2).
    #[serde(default)]
    pub tunnel_reconnect_pending: Option<String>,
    /// Optional public hostname of the user's own Cloudflare named tunnel.
    /// With a stored tunnel token it gives a fixed Connector URL; without it
    /// the quick tunnel is used and its URL changes on every restart.
    #[serde(default)]
    pub tunnel_hostname: Option<String>,
    /// Persistent per-install UUID used for idempotent cloud provisioning.
    /// Generated once and kept across updates, token rotation, and mode switches.
    #[serde(default)]
    pub install_id: Option<String>,
    /// True when the stored `tunnel_hostname` was provisioned through the
    /// Rusty Muse cloud service (false for manual own-domain setup or quick mode).
    #[serde(default)]
    pub tunnel_provisioned: bool,
    /// Optional: automatically copy the quick-tunnel Connector URL (URL only,
    /// never the bearer token) to the clipboard when a quick tunnel reaches
    /// Ready. Default off; ignored when a stable named endpoint is configured.
    #[serde(default)]
    pub tunnel_auto_copy_url: bool,
    /// Animated tray and taskbar/window RM line icon (startup, hover and
    /// hourly morph). Default on; respects OS reduced-motion settings.
    pub icon_animation_enabled: bool,
    /// Linux-only opt-in safe mode: forces software rendering (disables DMA-BUF
    /// and accelerated compositing) and XWayland fallback when `DISPLAY` is
    /// available. Ignored on Windows.
    #[serde(default)]
    pub linux_safe_mode: bool,
}

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub width: u32,
    pub height: u32,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            window: WindowState::default(),
            hidden_threshold_minutes: DEFAULT_THRESHOLD_MINUTES,
            gpu_acceleration: true,
            destroy_enabled: false,
            destroy_default_applied: true,
            legacy_keep_ready: None,
            start_with_windows: false,
            first_hide_notice_shown: false,
            download_complete_dialog: true,
            zoom_factor: DEFAULT_ZOOM_FACTOR,
            update_check_enabled: true,
            last_update_check: None,
            last_update_failure: None,
            dismissed_version: None,
            dismissed_at: None,
            update_channel: None,
            mcp_port: DEFAULT_MCP_PORT,
            file_access: FileAccessConfig::default(),
            computer_use: ComputerUseConfig::default(),
            tunnel_enabled: false,
            tunnel_reconnect_pending: None,
            tunnel_hostname: None,
            install_id: None,
            tunnel_provisioned: false,
            tunnel_auto_copy_url: false,
            icon_animation_enabled: true,
            linux_safe_mode: false,
        }
    }
}

impl Config {
    /// Active update channel: explicit user choice if set, otherwise derived
    /// from the compiled package version.
    pub fn effective_update_channel(&self) -> UpdateChannel {
        self.update_channel
            .unwrap_or_else(|| default_update_channel(env!("CARGO_PKG_VERSION")))
    }

    /// 1.1.x wrote `keep_ready` and had no `destroy_enabled`. 1.1.2 carried the
    /// opposite choice across the upgrade, which turned destroy on for most
    /// installs and defeated the work preserving default. Since 1.1.3 Enable
    /// destroy is off for every install, once: a file loaded without the marker
    /// has the old choice cleared and the retired key consumed, and the next
    /// save writes the marker, so a tick made after that is kept for good.
    fn migrate_retired_switch(&mut self) {
        let retired = self.legacy_keep_ready.take();
        if self.destroy_default_applied {
            return;
        }
        let previous = retired
            .map(|keep_ready| !keep_ready)
            .unwrap_or(self.destroy_enabled);
        self.destroy_enabled = false;
        self.destroy_default_applied = true;
        log::info!(
            "config: Enable destroy reset to off once (was {previous}); a later tick is kept"
        );
    }

    /// Keeps hand edited values inside ranges the app can survive. Returns the
    /// number of capability tokens dropped because the level is not Trusted chat.
    pub fn sanitize(&mut self) -> usize {
        self.hidden_threshold_minutes = self
            .hidden_threshold_minutes
            .clamp(MIN_THRESHOLD_MINUTES, MAX_THRESHOLD_MINUTES);
        self.window.width = self.window.width.clamp(MIN_WINDOW_WIDTH, 10_000);
        self.window.height = self.window.height.clamp(MIN_WINDOW_HEIGHT, 10_000);
        // A hand edited file can hold `null`, a string of digits or a division
        // by zero result. Clamping alone would keep a NaN a NaN, so a value
        // that is not a usable number goes back to the default.
        self.zoom_factor = if self.zoom_factor.is_finite() && self.zoom_factor > 0.0 {
            self.zoom_factor.clamp(MIN_ZOOM_FACTOR, MAX_ZOOM_FACTOR)
        } else {
            DEFAULT_ZOOM_FACTOR
        };
        if !(MIN_MCP_PORT..=MAX_MCP_PORT).contains(&self.mcp_port) {
            self.mcp_port = DEFAULT_MCP_PORT;
        }
        let app_dirs = crate::file_bridge::current_app_dirs();
        self.file_access
            .allowed_folders
            .retain(|entry| crate::file_bridge::grant_entry_allowed(entry, &app_dirs));
        self.file_access.max_file_bytes = self
            .file_access
            .max_file_bytes
            .clamp(MIN_MAX_FILE_BYTES, MAX_MAX_FILE_BYTES);
        self.file_access.max_chunk_bytes = self
            .file_access
            .max_chunk_bytes
            .clamp(MIN_MAX_CHUNK_BYTES, MAX_MAX_CHUNK_BYTES)
            .min(self.file_access.max_file_bytes);
        self.computer_use
            .allowed_apps
            .retain(|entry| !entry.trim().is_empty());
        self.computer_use
            .denied_apps
            .retain(|entry| !entry.trim().is_empty());
        self.computer_use
            .trusted_chats
            .retain(|entry| !entry.id.trim().is_empty());
        if self
            .tunnel_reconnect_pending
            .as_deref()
            .is_some_and(|version| version.trim().is_empty())
        {
            self.tunnel_reconnect_pending = None;
        }
        self.tunnel_hostname = self
            .tunnel_hostname
            .as_deref()
            .and_then(|host| crate::tunnel::validate_hostname(host).ok());
        if self.tunnel_hostname.is_none() {
            self.tunnel_provisioned = false;
        }
        self.install_id = self
            .install_id
            .as_deref()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| crate::provision::is_valid_install_id(id));
        // Tokens exist only in Trusted chat. An upgraded config whose level was
        // lowered by hand, or by an older build, loses them here.
        if self.computer_use.level != ComputerUseLevel::TrustedChat {
            let dropped = self.computer_use.trusted_chats.len();
            self.computer_use.trusted_chats.clear();
            return dropped;
        }
        0
    }
}

/// Minimal startup rendering flags read before GTK initializes on Linux.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LinuxRenderConfigFlags {
    pub linux_safe_mode: bool,
    pub gpu_acceleration: bool,
}

#[cfg(any(target_os = "linux", test))]
impl Default for LinuxRenderConfigFlags {
    fn default() -> Self {
        Self {
            linux_safe_mode: false,
            gpu_acceleration: true,
        }
    }
}

/// Reads only `linux_safe_mode` and `gpu_acceleration` from `config.json`
/// before GTK starts on Linux. Missing or invalid files fall back to defaults.
#[cfg(any(target_os = "linux", test))]
pub fn load_linux_render_flags(path: &Path) -> LinuxRenderConfigFlags {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<LinuxRenderConfigFlags>(&text).ok())
        .unwrap_or_default()
}

/// Reads the config file. Missing or unreadable file, and any parse error, both
/// fall back to safe defaults so the app always starts.
pub fn load(path: &Path) -> Config {
    let mut config = match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Config>(&text) {
            Ok(config) => config,
            Err(error) => {
                log::warn!(
                    "config file {} is not valid JSON ({}), using defaults",
                    path.display(),
                    error
                );
                Config::default()
            }
        },
        Err(_) => Config::default(),
    };
    config.migrate_retired_switch();
    let dropped = config.sanitize();
    if dropped > 0 {
        log::warn!(
            "config: dropped {dropped} trusted chat token(s), the level is not Trusted chat"
        );
        crate::audit::record(
            "computer_use",
            "drop_trusted_chats",
            "allowed",
            &format!("{dropped} token(s)"),
            "level is not Trusted chat",
        );
    }
    config
}

pub fn save(path: &Path, config: &Config) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Trusted chat capability tokens live in secret_store (DPAPI on Windows,
    // 0600 on Linux) and are never written in plaintext to config.json.
    let mut persisted = config.clone();
    for session in &mut persisted.computer_use.trusted_chats {
        session.token.clear();
    }
    let text = serde_json::to_string_pretty(&persisted).map_err(std::io::Error::other)?;
    write_atomically(path, &format!("{text}\n"))
}

/// Writes `contents` through `util::write_atomically`: an exclusive, randomly
/// named temp file that is flushed and renamed over the target. A crash halfway
/// through leaves the previous file intact, a reader never sees half a
/// document, and a planted file or symlink is never opened.
pub fn write_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    crate::util::write_atomically(path, contents.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("muse-config-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("config.json")
    }

    #[test]
    fn an_atomic_write_replaces_the_file_and_leaves_no_temp_file() {
        let path = temp_config_path("atomic");
        write_atomically(&path, "{\"first\":true}").expect("first write");
        write_atomically(&path, "{\"second\":true}").expect("second write");
        assert_eq!(
            fs::read_to_string(&path).expect("read back"),
            "{\"second\":true}"
        );
        let dir = path.parent().expect("parent");
        let leftovers: Vec<String> = fs::read_dir(dir)
            .expect("list the folder")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".tmp") || name.ends_with(".rmtmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "a temp file was left behind: {leftovers:?}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    // A-16: config.json holds the Trusted chat capability tokens, so only the
    // owner may read it.
    #[cfg(unix)]
    #[test]
    fn saved_config_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp_config_path("a16-mode");
        save(&path, &Config::default()).expect("save");
        let meta = fs::metadata(&path).expect("stat config");
        let mode = meta.permissions().mode();
        assert_eq!(mode & 0o077, 0, "config.json mode is {mode:o}");
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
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
    #[test]
    fn save_never_follows_a_planted_temp_symlink() {
        let path = temp_config_path("a01-plant");
        let dir = path.parent().expect("parent").to_path_buf();
        let outside = temp_config_path("a01-plant-outside");
        let victim = outside.parent().expect("parent").join("victim.txt");
        fs::write(&victim, "safe").expect("write victim");
        std::os::unix::fs::symlink(&victim, dir.join("config.json.tmp")).expect("plant");

        save(&path, &Config::default()).expect("save");

        assert_eq!(fs::read_to_string(&victim).expect("read victim"), "safe");
        let meta = fs::symlink_metadata(&path).expect("config.json exists");
        assert!(
            meta.file_type().is_file(),
            "config.json must be a regular file"
        );
        let text = fs::read_to_string(&path).expect("read config");
        serde_json::from_str::<serde_json::Value>(&text).expect("config.json is valid JSON");
        assert_eq!(
            fs::read_link(dir.join("config.json.tmp")).expect("planted symlink is untouched"),
            victim
        );
        assert_eq!(
            entry_names(&dir),
            vec!["config.json".to_string(), "config.json.tmp".to_string()],
            "no temp file may be left behind"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(outside.parent().expect("parent"));
    }

    #[test]
    fn a_failed_rename_leaves_no_temp_file() {
        let path = temp_config_path("rename-fail");
        let dir = path.parent().expect("parent").to_path_buf();
        fs::create_dir_all(path.join("occupied")).expect("directory at the target");

        assert!(save(&path, &Config::default()).is_err());

        assert_eq!(
            entry_names(&dir),
            vec!["config.json".to_string()],
            "a temp file was left behind"
        );
        assert!(path.is_dir(), "the directory at the target stays");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_match_the_documented_values() {
        let config = Config::default();
        assert_eq!(config.hidden_threshold_minutes, 30);
        assert!(config.gpu_acceleration);
        assert!(!config.destroy_enabled);
        assert!(
            config.destroy_default_applied,
            "a new install is already on the 1.1.3 default"
        );
        assert_eq!(config.legacy_keep_ready, None);
        assert!(!config.start_with_windows);
        assert!(!config.first_hide_notice_shown);
        assert!(config.download_complete_dialog);
        assert_eq!(config.zoom_factor, 1.0);
        assert_eq!(config.window.width, 1400);
        assert_eq!(config.window.height, 900);
        assert_eq!(config.window.x, None);
        assert!(!config.window.maximized);
        assert!(!config.tunnel_enabled);
        assert_eq!(config.tunnel_reconnect_pending, None);
        assert!(config.icon_animation_enabled);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = temp_config_path("missing");
        assert_eq!(load(&path), Config::default());
    }

    #[test]
    fn corrupt_file_gives_defaults() {
        let path = temp_config_path("corrupt");
        fs::write(&path, "{ this is not json").expect("write corrupt file");
        assert_eq!(load(&path), Config::default());
    }

    #[test]
    fn partial_file_keeps_written_values_and_defaults_the_rest() {
        let path = temp_config_path("partial");
        fs::write(
            &path,
            r#"{"hidden_threshold_minutes": 5, "keep_ready": true}"#,
        )
        .expect("write partial file");
        let config = load(&path);
        assert_eq!(config.hidden_threshold_minutes, 5);
        assert!(
            !config.destroy_enabled,
            "a 1.1 config that kept the window ready must not start destroying it"
        );
        assert!(config.gpu_acceleration);
        assert!(
            config.download_complete_dialog,
            "a config file written before the option existed must keep the dialog on"
        );
        assert_eq!(config.window.width, 1400);
    }

    #[test]
    fn a_config_file_written_before_zoom_existed_stays_at_hundred_percent() {
        let path = temp_config_path("before-zoom");
        fs::write(&path, r#"{"hidden_threshold_minutes": 5}"#).expect("write old file");
        assert_eq!(load(&path).zoom_factor, DEFAULT_ZOOM_FACTOR);
    }

    #[test]
    fn the_exact_1_1_2_config_shape_migrates_destroy_to_off_once() {
        // This is the JSON a 1.1.2 build wrote: `destroy_enabled` present,
        // `destroy_default_applied` and `legacy_keep_ready` absent, plus the
        // zoom and dialog keys that build knew. Both 1.1.2 outcomes (the ticked
        // box written by the keep_ready conversion, and an off box) must come
        // out off once, and a later save must pin the choice with the marker.
        let path = temp_config_path("shape-1-1-2");
        fs::write(
            &path,
            r#"{
  "hidden_threshold_minutes": 30,
  "gpu_acceleration": true,
  "start_with_windows": false,
  "first_hide_notice_shown": true,
  "download_complete_dialog": true,
  "destroy_enabled": true,
  "zoom_factor": 1.5
}"#,
        )
        .expect("write 1.1.2 file");
        let config = load(&path);
        assert!(
            !config.destroy_enabled,
            "the 1.1.2 on state resets to off exactly once"
        );
        assert!(
            config.destroy_default_applied,
            "the marker is written so a later tick is kept"
        );
        assert_eq!(config.legacy_keep_ready, None);
        assert_eq!(config.zoom_factor, 1.5, "unrelated keys are untouched");
        save(&path, &config).expect("save the migrated config");
        let reloaded = load(&path);
        assert!(
            reloaded.destroy_default_applied,
            "the marker survives the save"
        );
        // The one-time job is done: a tick after the migration is kept.
        let mut ticked = reloaded;
        ticked.destroy_enabled = true;
        save(&path, &ticked).expect("save the ticked config");
        assert!(load(&path).destroy_enabled, "a later tick is never reset");
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn zoom_is_clamped_to_the_supported_range() {
        let path = temp_config_path("zoom-clamp");
        for (written, expected) in [
            ("0.1", MIN_ZOOM_FACTOR),
            ("0.5", MIN_ZOOM_FACTOR),
            ("1.5", 1.5),
            ("2.0", 2.0),
            ("3.0", MAX_ZOOM_FACTOR),
            ("7", MAX_ZOOM_FACTOR),
        ] {
            fs::write(&path, format!(r#"{{"zoom_factor": {written}}}"#)).expect("write zoom file");
            assert_eq!(load(&path).zoom_factor, expected, "written {written}");
        }
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn an_unusable_zoom_value_falls_back_to_the_default() {
        let path = temp_config_path("zoom-nan");
        fs::write(&path, r#"{"zoom_factor": -3}"#).expect("write unusable zoom");
        assert_eq!(load(&path).zoom_factor, DEFAULT_ZOOM_FACTOR);

        let mut config = Config {
            zoom_factor: f64::NAN,
            ..Config::default()
        };
        config.sanitize();
        assert_eq!(config.zoom_factor, DEFAULT_ZOOM_FACTOR);

        let mut config = Config {
            zoom_factor: f64::INFINITY,
            ..Config::default()
        };
        config.sanitize();
        assert_eq!(config.zoom_factor, DEFAULT_ZOOM_FACTOR);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn zoom_survives_a_save_and_load() {
        let path = temp_config_path("zoom-round-trip");
        save(
            &path,
            &Config {
                zoom_factor: 1.5,
                ..Config::default()
            },
        )
        .expect("save config");
        assert_eq!(load(&path).zoom_factor, 1.5);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let path = temp_config_path("clamp");
        fs::write(
            &path,
            r#"{"hidden_threshold_minutes": 0, "window": {"width": 10, "height": 99999}}"#,
        )
        .expect("write clamp file");
        let config = load(&path);
        assert_eq!(config.hidden_threshold_minutes, MIN_THRESHOLD_MINUTES);
        assert_eq!(config.window.width, MIN_WINDOW_WIDTH);
        assert_eq!(config.window.height, 10_000);
    }

    #[test]
    fn a_1_1_keep_ready_config_migrates_without_changing_behaviour() {
        let path = temp_config_path("migrate-keep-ready-true");
        fs::write(&path, r#"{"keep_ready": true}"#).expect("write 1.1 file");
        let config = load(&path);
        assert!(
            !config.destroy_enabled,
            "keep_ready true meant never destroy"
        );
        assert_eq!(
            config.legacy_keep_ready, None,
            "the retired key is consumed"
        );
        assert!(
            !serde_json::to_string(&config)
                .expect("serialise")
                .contains("keep_ready"),
            "the retired key must not be written back"
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn a_1_1_config_that_destroyed_is_reset_to_off_once() {
        let path = temp_config_path("migrate-keep-ready-false");
        fs::write(&path, r#"{"keep_ready": false}"#).expect("write 1.1 file");
        let config = load(&path);
        assert!(
            !config.destroy_enabled,
            "1.1.2 turned this install into a destroying one; 1.1.3 resets it once"
        );
        assert!(config.destroy_default_applied);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn a_file_holding_both_switches_is_reset_once() {
        let path = temp_config_path("migrate-both");
        fs::write(
            &path,
            r#"{"keep_ready": true, "destroy_enabled": true, "destroy_default_applied": false}"#,
        )
        .expect("write file with both switches");
        let config = load(&path);
        assert!(
            !config.destroy_enabled,
            "the half migrated file is reset once, whatever the two keys say"
        );
        assert!(config.destroy_default_applied);
        assert_eq!(config.legacy_keep_ready, None);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn a_tick_after_the_reset_is_never_cleared_again() {
        let path = temp_config_path("migrate-tick-kept");
        fs::write(&path, r#"{"keep_ready": false}"#).expect("write 1.1 file");
        let mut config = load(&path);
        assert!(!config.destroy_enabled);
        config.destroy_enabled = true;
        save(&path, &config).expect("save the tick");
        let reloaded = load(&path);
        assert!(
            reloaded.destroy_enabled,
            "the one time reset must not clear a tick the user made afterwards"
        );
        assert!(reloaded.destroy_default_applied);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn a_config_without_either_switch_defaults_to_destroy_off() {
        let path = temp_config_path("migrate-fresh");
        fs::write(&path, "{}").expect("write empty file");
        assert!(!load(&path).destroy_enabled);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn a_retired_key_is_dropped_by_the_next_save() {
        let path = temp_config_path("migrate-write-back");
        fs::write(&path, r#"{"keep_ready": false}"#).expect("write 1.1 file");
        let config = load(&path);
        save(&path, &config).expect("save migrated config");
        let text = fs::read_to_string(&path).expect("read back");
        assert!(
            !text.contains("keep_ready"),
            "wrote back the retired key: {text}"
        );
        assert!(text.contains("\"destroy_enabled\": false"));
        assert!(text.contains("\"destroy_default_applied\": true"));
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn round_trip_save_and_load() {
        let path = temp_config_path("round-trip");
        let config = Config {
            destroy_enabled: true,
            download_complete_dialog: false,
            window: WindowState {
                x: Some(-1200),
                y: Some(40),
                maximized: true,
                ..WindowState::default()
            },
            ..Config::default()
        };
        save(&path, &config).expect("save config");
        assert_eq!(load(&path), config);
    }

    #[test]
    fn update_channel_defaults_from_version_and_persists_override() {
        assert_eq!(default_update_channel("1.1.6"), UpdateChannel::Stable);
        assert_eq!(default_update_channel("1.2.0-beta.2"), UpdateChannel::Beta);
        let path = temp_config_path("update-channel");
        fs::write(&path, r#"{"hidden_threshold_minutes": 15}"#).expect("write legacy");
        assert_eq!(load(&path).update_channel, None);
        let mut config = load(&path);
        config.update_channel = Some(UpdateChannel::Stable);
        save(&path, &config).expect("save channel");
        assert_eq!(load(&path).update_channel, Some(UpdateChannel::Stable));
        assert_eq!(
            load(&path).effective_update_channel(),
            UpdateChannel::Stable
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn bridge_settings_default_to_off_and_sanitize_port() {
        let path = temp_config_path("bridge-defaults");
        fs::write(&path, r#"{"mcp_port": 80}"#).expect("write low port");
        let loaded = load(&path);
        assert_eq!(loaded.file_access.level, FileAccessLevel::Off);
        assert!(loaded.file_access.allowed_folders.is_empty());
        assert_eq!(loaded.file_access.approval_default, ApprovalDefault::Allow);
        assert!(loaded.file_access.show_dotfiles);
        assert!(loaded.file_access.follow_symlinks);
        assert!(loaded.file_access.chunked_transfer);
        assert_eq!(loaded.file_access.max_file_bytes, DEFAULT_MAX_FILE_BYTES);
        assert_eq!(loaded.file_access.max_chunk_bytes, DEFAULT_MAX_CHUNK_BYTES);
        assert_eq!(loaded.computer_use.level, ComputerUseLevel::Off);
        assert!(loaded.computer_use.allowed_apps.is_empty());
        assert!(loaded.computer_use.denied_apps.is_empty());
        assert_eq!(loaded.computer_use.elevated_policy, ElevatedPolicy::Ask);
        assert_eq!(loaded.computer_use.trusted_expiry, TrustedExpiry::Minutes30);
        assert!(loaded.computer_use.trusted_chats.is_empty());
        assert_eq!(loaded.computer_use.trust_cooldown_until, None);
        assert_eq!(loaded.mcp_port, DEFAULT_MCP_PORT);
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    // Feature: beta5-audit-fixes, Property 3: Leaving Trusted chat revokes every capability token
    /// **Validates: Requirements 3.2**
    #[test]
    fn leaving_trusted_chat_revokes_every_capability_token() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const LEVELS: [ComputerUseLevel; 5] = [
            ComputerUseLevel::Off,
            ComputerUseLevel::ObserveOnly,
            ComputerUseLevel::AskEveryAction,
            ComputerUseLevel::TrustedAllowlist,
            ComputerUseLevel::TrustedChat,
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let count = rng.int_in(0, 8) as usize;
            let mut cfg = ComputerUseConfig {
                level: ComputerUseLevel::TrustedChat,
                ..ComputerUseConfig::default()
            };
            for i in 0..count {
                cfg.trusted_chats.push(TrustedChatSession {
                    id: format!("c{i}"),
                    label: format!("Chat {i}"),
                    token: format!("cap-token-{i}"),
                    expiry: TrustedExpiry::Forever,
                    created_at_epoch: 100,
                    expires_at_epoch: None,
                });
            }
            let target = rng.pick(&LEVELS);
            let revoked = apply_computer_use_level(&mut cfg, target, 1000);
            assert_eq!(cfg.level, target);
            if target == ComputerUseLevel::TrustedChat {
                assert_eq!(revoked, 0);
                assert_eq!(cfg.trusted_chats.len(), count);
            } else {
                assert_eq!(revoked, count);
                assert!(cfg.trusted_chats.is_empty());
            }
        });
    }

    // Feature: beta6-reaudit-fixes, Property 5: Tokens exist only in Trusted chat after load
    /// **Validates: Requirements 7.3**
    #[test]
    fn tokens_exist_only_in_trusted_chat_after_load() {
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};

        const LEVELS: [ComputerUseLevel; 5] = [
            ComputerUseLevel::Off,
            ComputerUseLevel::ObserveOnly,
            ComputerUseLevel::AskEveryAction,
            ComputerUseLevel::TrustedAllowlist,
            ComputerUseLevel::TrustedChat,
        ];
        const EXPIRIES: [TrustedExpiry; 3] = [
            TrustedExpiry::Minutes30,
            TrustedExpiry::Hours2,
            TrustedExpiry::Forever,
        ];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let level = rng.pick(&LEVELS);
            let mut config = Config::default();
            config.computer_use.level = level;
            config.computer_use.trusted_chats = rng.vec_of(5, |rng| {
                let expiry = rng.pick(&EXPIRIES);
                TrustedChatSession {
                    id: format!("id-{}", rng.ascii_string(8)),
                    label: rng.ascii_string(16),
                    token: format!("tok-{}", rng.ascii_string(32)),
                    expiry,
                    created_at_epoch: 100,
                    expires_at_epoch: expiry.duration_secs().map(|secs| 100 + secs),
                }
            });
            let count = config.computer_use.trusted_chats.len();
            let dropped = config.sanitize();
            if level == ComputerUseLevel::TrustedChat {
                assert_eq!(config.computer_use.trusted_chats.len(), count);
                assert_eq!(dropped, 0);
            } else {
                assert!(config.computer_use.trusted_chats.is_empty());
                assert_eq!(dropped, count);
            }
        });
    }

    // P-01 regression: load must write a drop_trusted_chats audit entry when a
    // lowered level drops stored side-chat tokens.
    #[test]
    fn load_audits_dropped_trusted_chat_tokens_when_level_is_not_trusted_chat() {
        let log_dir = std::env::temp_dir().join(format!("muse-p01-audit-{}", std::process::id()));
        crate::logging::init(&log_dir);
        let before = crate::audit::read_recent(200)
            .iter()
            .filter(|line| line.contains("action=drop_trusted_chats"))
            .count();

        let cfg_path = temp_config_path("p01-drop-audit");
        let mut lowered = Config::default();
        lowered.computer_use.level = ComputerUseLevel::AskEveryAction;
        lowered.computer_use.trusted_chats = vec![
            TrustedChatSession {
                id: "chat-1".to_string(),
                label: "One".to_string(),
                token: "tok-one-secret".to_string(),
                expiry: TrustedExpiry::Minutes30,
                created_at_epoch: 100,
                expires_at_epoch: Some(1900),
            },
            TrustedChatSession {
                id: "chat-2".to_string(),
                label: "Two".to_string(),
                token: "tok-two-secret".to_string(),
                expiry: TrustedExpiry::Hours2,
                created_at_epoch: 100,
                expires_at_epoch: Some(7300),
            },
        ];
        fs::write(
            &cfg_path,
            serde_json::to_string(&lowered).expect("serialize lowered config"),
        )
        .expect("write lowered config");
        let loaded = load(&cfg_path);
        assert!(loaded.computer_use.trusted_chats.is_empty());

        let after_lines = crate::audit::read_recent(200);
        let after = after_lines
            .iter()
            .filter(|line| line.contains("action=drop_trusted_chats"))
            .count();
        assert_eq!(
            after,
            before + 1,
            "expected one drop_trusted_chats audit entry at load"
        );
        assert!(
            after_lines.iter().any(|line| {
                line.contains("subsystem=computer_use")
                    && line.contains("action=drop_trusted_chats")
                    && line.contains("2 token(s)")
            }),
            "expected 2 token(s) in drop_trusted_chats audit entry"
        );

        let keep_path = temp_config_path("p01-keep-audit");
        let mut kept = Config::default();
        kept.computer_use.level = ComputerUseLevel::TrustedChat;
        kept.computer_use.trusted_chats = vec![TrustedChatSession {
            id: "chat-keep".to_string(),
            label: "Keep".to_string(),
            token: "tok-keep-secret".to_string(),
            expiry: TrustedExpiry::Forever,
            created_at_epoch: 100,
            expires_at_epoch: None,
        }];
        fs::write(
            &keep_path,
            serde_json::to_string(&kept).expect("serialize kept config"),
        )
        .expect("write kept config");
        let loaded_keep = load(&keep_path);
        assert_eq!(loaded_keep.computer_use.trusted_chats.len(), 1);
        let final_count = crate::audit::read_recent(200)
            .iter()
            .filter(|line| line.contains("action=drop_trusted_chats"))
            .count();
        assert_eq!(final_count, before + 1);

        let _ = fs::remove_dir_all(cfg_path.parent().expect("parent"));
        let _ = fs::remove_dir_all(keep_path.parent().expect("parent"));
    }

    #[test]
    fn icon_animation_defaults_on_for_old_configs_and_round_trips() {
        let path = temp_config_path("icon-anim-toggle");
        fs::write(&path, r#"{"hidden_threshold_minutes": 30}"#).expect("write old config");
        assert!(
            load(&path).icon_animation_enabled,
            "missing icon_animation_enabled key must default to true"
        );
        let cfg = Config {
            icon_animation_enabled: false,
            ..Config::default()
        };
        save(&path, &cfg).expect("save disabled toggle");
        assert!(
            !load(&path).icon_animation_enabled,
            "explicit false must persist across save and load"
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    // A16-01: tunnel_enabled and tunnel_reconnect_pending persist across config
    // load/save while blank markers sanitize to None and disabled stays disabled.
    #[test]
    fn tunnel_enabled_and_reconnect_marker_persist_and_sanitize_across_reload() {
        let path = temp_config_path("tunnel-persist");
        let enabled = Config {
            tunnel_enabled: true,
            tunnel_reconnect_pending: Some("1.2.0-beta.17".to_string()),
            ..Config::default()
        };
        save(&path, &enabled).expect("save enabled tunnel config");
        let loaded = load(&path);
        assert!(loaded.tunnel_enabled, "enabled tunnel must persist");
        assert_eq!(
            loaded.tunnel_reconnect_pending.as_deref(),
            Some("1.2.0-beta.17")
        );

        let disabled = Config {
            tunnel_enabled: false,
            tunnel_reconnect_pending: None,
            ..Config::default()
        };
        save(&path, &disabled).expect("save disabled tunnel config");
        let loaded_off = load(&path);
        assert!(!loaded_off.tunnel_enabled, "disabled tunnel must stay off");
        assert_eq!(loaded_off.tunnel_reconnect_pending, None);

        fs::write(&path, r#"{"tunnel_reconnect_pending": "   "}"#).expect("write blank marker");
        assert_eq!(
            load(&path).tunnel_reconnect_pending,
            None,
            "blank tunnel_reconnect_pending must sanitize to None"
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    // Group 4 hardening: hand-edited tunnel_hostname is normalized and invalid
    // or trycloudflare.com values sanitize back to None.
    #[test]
    fn tunnel_hostname_is_sanitized_on_load() {
        let path = temp_config_path("tunnel-hostname-sanitize");
        fs::write(&path, r#"{"tunnel_hostname": "  MCP.Example.COM  "}"#).expect("write valid");
        assert_eq!(
            load(&path).tunnel_hostname.as_deref(),
            Some("mcp.example.com")
        );

        for bad in [
            r#"{"tunnel_hostname": "   "}"#,
            r#"{"tunnel_hostname": "https://mcp.example.com/mcp"}"#,
            r#"{"tunnel_hostname": "foo.trycloudflare.com"}"#,
        ] {
            fs::write(&path, bad).expect("write bad hostname");
            assert_eq!(
                load(&path).tunnel_hostname,
                None,
                "invalid tunnel_hostname must sanitize to None: {bad}"
            );
        }
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    // beta.19: auto-copy quick-tunnel URL on Ready must exist, default off,
    // and persist cleanly across config save and reload.
    #[test]
    fn tunnel_auto_copy_url_defaults_off_in_serialized_config() {
        let val = serde_json::to_value(Config::default()).expect("serialize default config");
        assert_eq!(
            val.get("tunnel_auto_copy_url")
                .and_then(serde_json::Value::as_bool),
            Some(false),
            "tunnel_auto_copy_url must exist and default to false"
        );

        let path = temp_config_path("tunnel-auto-copy");
        fs::write(&path, r#"{"tunnel_enabled": true}"#).expect("write legacy config");
        assert!(
            !load(&path).tunnel_auto_copy_url,
            "missing tunnel_auto_copy_url must default to false"
        );

        let enabled = Config {
            tunnel_auto_copy_url: true,
            ..Config::default()
        };
        save(&path, &enabled).expect("save auto-copy true");
        assert!(
            load(&path).tunnel_auto_copy_url,
            "explicit true must persist across reload"
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    // Group 2: persistent per-install UUID install_id must exist in Config
    // (default None, preserved across reload, sanitized when invalid, and
    // retained when clearing stable endpoint).
    #[test]
    fn install_id_field_exists_and_persists_across_config_reload() {
        let val = serde_json::to_value(Config::default()).expect("serialize default config");
        assert!(
            val.as_object()
                .is_some_and(|obj| obj.contains_key("install_id")),
            "Config must carry persistent install_id field"
        );

        let path = temp_config_path("install-id-persist");
        let id = crate::provision::generate_install_id().expect("generate install_id");
        let cfg = Config {
            install_id: Some(id.clone()),
            tunnel_hostname: Some("u-1234567890ab.inventads.com".to_string()),
            tunnel_provisioned: true,
            ..Config::default()
        };
        save(&path, &cfg).expect("save config with install_id");
        let mut loaded = load(&path);
        assert_eq!(loaded.install_id.as_deref(), Some(id.as_str()));
        assert!(loaded.tunnel_provisioned);

        // Clearing stable endpoint keeps install_id intact and resets tunnel_provisioned.
        loaded.tunnel_hostname = None;
        save(&path, &loaded).expect("save cleared endpoint");
        let after_clear = load(&path);
        assert_eq!(after_clear.install_id.as_deref(), Some(id.as_str()));
        assert!(!after_clear.tunnel_provisioned);

        fs::write(&path, r#"{"install_id": "not-a-uuid"}"#).expect("write bad install_id");
        assert_eq!(
            load(&path).install_id,
            None,
            "invalid install_id must sanitize to None"
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn linux_safe_mode_defaults_off_and_pre_gtk_flags_read_cleanly() {
        assert!(!Config::default().linux_safe_mode);
        let path = temp_config_path("linux-safe-mode");
        assert_eq!(
            load_linux_render_flags(&path),
            LinuxRenderConfigFlags {
                linux_safe_mode: false,
                gpu_acceleration: true,
            }
        );

        let cfg = Config {
            linux_safe_mode: true,
            gpu_acceleration: false,
            ..Config::default()
        };
        save(&path, &cfg).expect("save config with linux_safe_mode");
        let reloaded = load(&path);
        assert!(reloaded.linux_safe_mode);
        assert!(!reloaded.gpu_acceleration);
        assert_eq!(
            load_linux_render_flags(&path),
            LinuxRenderConfigFlags {
                linux_safe_mode: true,
                gpu_acceleration: false,
            }
        );

        fs::write(&path, "{broken").expect("write invalid json");
        assert_eq!(
            load_linux_render_flags(&path),
            LinuxRenderConfigFlags::default()
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }
}
