//! User preferences persisted as TOML in `$XDG_CONFIG_HOME/gmail-native/config.toml`.
//!
//! Contains no secrets. OAuth tokens never live here (they go to the Secret Service).

use std::fs;
use std::path::PathBuf;

use relm4::gtk::glib;
use serde::{Deserialize, Serialize};

use crate::errors::Result;
use crate::gmail::auth::OAuthClient;
use crate::models::label::Category;
use crate::models::notify::NotifySettings;

/// Gmail-style list density.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Density {
    Comfortable,
    #[default]
    Cozy,
    Compact,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Comfortable, Density::Cozy, Density::Compact];

    pub fn label(self) -> &'static str {
        match self {
            Density::Comfortable => "Comfortable",
            Density::Cozy => "Cozy",
            Density::Compact => "Compact",
        }
    }

    /// CSS class set on the window; the stylesheet derives row metrics from it.
    pub fn css_class(self) -> &'static str {
        match self {
            Density::Comfortable => "gm-density-comfortable",
            Density::Cozy => "gm-density-cozy",
            Density::Compact => "gm-density-compact",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorSchemePref {
    #[default]
    System,
    Light,
    Dark,
}

impl ColorSchemePref {
    pub const ALL: [ColorSchemePref; 3] = [
        ColorSchemePref::System,
        ColorSchemePref::Light,
        ColorSchemePref::Dark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ColorSchemePref::System => "System",
            ColorSchemePref::Light => "Light",
            ColorSchemePref::Dark => "Dark",
        }
    }
}

/// Where the conversation is shown relative to the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadingPane {
    /// The conversation replaces the list (Gmail's default).
    #[default]
    Off,
    /// List on the left, conversation on the right.
    Right,
    /// List above, conversation below.
    Below,
}

impl ReadingPane {
    pub const ALL: [ReadingPane; 3] = [ReadingPane::Off, ReadingPane::Right, ReadingPane::Below];

    pub fn label(self) -> &'static str {
        match self {
            ReadingPane::Off => "No split",
            ReadingPane::Right => "Right of the list",
            ReadingPane::Below => "Below the list",
        }
    }

    pub fn is_split(self) -> bool {
        self != ReadingPane::Off
    }
}

/// Inbox preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InboxSettings {
    /// Optional tabs switched on besides Primary, Promotions and Social.
    pub extra_tabs: Vec<Category>,
}

impl InboxSettings {
    pub fn tabs(&self) -> Vec<Category> {
        Category::tabs(&self.extra_tabs)
    }

    pub fn set_tab(&mut self, category: Category, enabled: bool) {
        self.extra_tabs.retain(|c| *c != category);
        if enabled && Category::OPTIONAL_TABS.contains(&category) {
            self.extra_tabs.push(category);
        }
    }
}

/// Delays offered for undo-send, in seconds (0 = send immediately).
pub const UNDO_DELAYS: [u32; 5] = [0, 5, 10, 20, 30];

/// Choices offered in Settings for [`SyncSettings::max_cached_messages`]. The default
/// (30) is deliberately small: this is a cap on how many of the *most recent*
/// conversations per view are kept synced and fetched eagerly, not a hard limit on what
/// Gmail holds. Older mail is always still reachable through search (`q=`), which goes
/// straight to Gmail rather than the capped local cache.
pub const CACHE_SIZE_CHOICES: [u32; 6] = [10, 20, 30, 50, 100, 200];

/// Choices offered in Settings for [`SyncSettings::poll_interval_seconds`].
pub const POLL_INTERVAL_CHOICES: [u32; 11] = [2, 5, 10, 15, 30, 60, 120, 300, 600, 1800, 3600];

/// Shortest poll interval (seconds) accepted for the app and for the background notifier.
pub const MIN_POLL_SECONDS: u32 = 2;
/// Default poll interval (seconds) of the background notifier (window closed).
pub const DEFAULT_BACKGROUND_POLL_SECONDS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    /// How often (seconds) the app asks Gmail whether anything changed. Read once at
    /// start-up, so a change in Settings applies after a restart.
    pub poll_interval_seconds: u32,
    /// How often (seconds) the background notifier (`gmail-native-notifier`, running while
    /// the window is closed) checks for new mail. Minimum 2 s, default 5 s. The notifier
    /// re-reads it on every check, so a change applies without a restart.
    pub background_poll_interval_seconds: u32,
    /// How many of the newest conversations per mailbox/category are kept fetched and
    /// cached locally. Keeping this small is what makes the app feel fast: the first
    /// screen never has to wait on more than this many `threads.get` calls, and the
    /// local SQLite cache never has to hold (or FTS5-index) more rows than this times
    /// the number of views a person actually visits.
    pub max_cached_messages: u32,
    /// Upper bound for one account's local mail database, in megabytes; `0` = no limit.
    /// Past it, the least valuable cached data (old bodies first) is dropped until a predicted
    /// amount of headroom is free again (see `db::budget` and `db::cache::enforce_size_limit`).
    pub max_db_mb: u32,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            max_cached_messages: 30,
            // Gmail history checks are cheap (2 quota units); a 15-second default
            // noticeably reduces inbox arrival latency without approaching API limits.
            poll_interval_seconds: 15,
            background_poll_interval_seconds: DEFAULT_BACKGROUND_POLL_SECONDS,
            max_db_mb: 0,
        }
    }
}

/// Largest cap offered for the database size, in megabytes.
pub const MAX_DB_MB_LIMIT: u32 = 4096;

impl SyncSettings {
    /// The cap in megabytes, kept sane for a hand-edited file; `0` stays "unlimited".
    pub fn clamped_max_db_mb(&self) -> u32 {
        match self.max_db_mb {
            0 => 0,
            mb => mb.clamp(crate::db::budget::MIN_LIMIT_MB, MAX_DB_MB_LIMIT),
        }
    }

    /// A hand-edited config may hold anything; keep it inside a sane range so a typo
    /// cannot make the app try to cache zero or a million conversations.
    pub fn clamped_max_cached_messages(&self) -> u32 {
        self.max_cached_messages.clamp(5, 500)
    }

    /// Kept between 2 s and 1 h so a typo cannot hammer the API or stop checking for mail.
    pub fn poll_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(
            self.poll_interval_seconds.clamp(MIN_POLL_SECONDS, 3600),
        ))
    }

    /// The background notifier's interval, kept between 2 s and 1 h.
    pub fn background_poll_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(
            self.background_poll_interval_seconds
                .clamp(MIN_POLL_SECONDS, 3600),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComposeSettings {
    /// How long a message waits (as a saved draft) before it is really sent.
    pub undo_send_seconds: u32,
}

impl Default for ComposeSettings {
    fn default() -> Self {
        Self {
            undo_send_seconds: 10,
        }
    }
}

impl ComposeSettings {
    /// A hand-edited config may hold any number; snap it to something sensible.
    pub fn undo_delay_seconds(&self) -> u32 {
        self.undo_send_seconds
            .min(*UNDO_DELAYS.last().unwrap_or(&30))
    }
}

/// Legacy, read-only home of the Google OAuth client (type "Desktop app").
///
/// The app now keeps the client in the Secret Service (see
/// `gmail::credential_store`). A `[oauth]` section found here is still honoured, moved
/// into the keyring on first start, and no longer written back (`skip_serializing_if`),
/// so the secret leaves the disk. `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET`
/// override everything and are never stored anywhere.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuthSettings {
    pub client_id: String,
    pub client_secret: String,
}

impl OAuthSettings {
    pub fn is_empty(&self) -> bool {
        self.client_id.trim().is_empty() && self.client_secret.trim().is_empty()
    }
}

impl std::fmt::Debug for OAuthSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OAuthSettings(<redacted>)")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub density: Density,
    pub color_scheme: ColorSchemePref,
    pub sidebar_visible: bool,
    /// Email of the last signed-in account. The refresh token itself lives only
    /// in the Secret Service, never in this file.
    pub account: Option<String>,
    /// Every account that has signed in on this computer (their tokens are in the Secret
    /// Service); the account switcher lists these.
    pub accounts: Vec<String>,
    /// Download each account's Google profile photo (64x64 thumbnail kept locally).
    pub profile_photos: bool,
    /// Load remote (HTTPS) images in messages automatically, without the per-message
    /// "Load images" button. Off by default: remote images can tell the sender you read it.
    pub auto_load_remote_images: bool,
    /// Look up photos of message senders on Gravatar (sends a hash of the sender's address
    /// to gravatar.com). Off by default. Your own account photo does not need this.
    pub sender_photos: bool,
    /// Legacy plain-text client (see [`OAuthSettings`]); never serialised any more.
    #[serde(skip_serializing_if = "OAuthSettings::is_empty")]
    pub oauth: OAuthSettings,
    pub compose: ComposeSettings,
    pub reading_pane: ReadingPane,
    pub inbox: InboxSettings,
    pub notifications: NotifySettings,
    pub sync: SyncSettings,
    /// On window close, hand off to `gmail-native-notifier` — a separate, GTK-free
    /// process (see `crate::ipc`) — instead of quitting, so notifications keep working
    /// with far less memory than staying resident hidden would cost. Snoozed
    /// conversations only resurface while the window itself is open. Quit from the
    /// account menu or with Ctrl+Q to skip the background helper entirely.
    pub background: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            density: Density::default(),
            color_scheme: ColorSchemePref::default(),
            sidebar_visible: true,
            account: None,
            accounts: Vec::new(),
            profile_photos: true,
            auto_load_remote_images: false,
            sender_photos: false,
            oauth: OAuthSettings::default(),
            compose: ComposeSettings::default(),
            reading_pane: ReadingPane::default(),
            inbox: InboxSettings::default(),
            notifications: NotifySettings::default(),
            sync: SyncSettings::default(),
            background: false,
        }
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

impl Config {
    /// Client from `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET`, if both are set.
    pub fn env_oauth_client() -> Option<OAuthClient> {
        let client_id = non_empty_env("GMAIL_NATIVE_CLIENT_ID")?;
        Some(OAuthClient {
            client_id: client_id.trim().to_owned(),
            client_secret: non_empty_env("GMAIL_NATIVE_CLIENT_SECRET").map(|s| s.trim().to_owned()),
        })
    }

    /// Client from a legacy `[oauth]` section of `config.toml`, if present.
    pub fn file_oauth_client(&self) -> Option<OAuthClient> {
        let client_id = self.oauth.client_id.trim();
        if client_id.is_empty() {
            return None;
        }
        let secret = self.oauth.client_secret.trim();
        Some(OAuthClient {
            client_id: client_id.to_owned(),
            client_secret: (!secret.is_empty()).then(|| secret.to_owned()),
        })
    }

    /// Adds `email` to the known accounts (case-insensitively, no duplicates).
    pub fn remember_account(&mut self, email: &str) {
        if !self.accounts.iter().any(|a| a.eq_ignore_ascii_case(email)) {
            self.accounts.push(email.to_owned());
        }
    }

    /// Removes `email` from the known accounts.
    pub fn forget_account(&mut self, email: &str) {
        self.accounts.retain(|a| !a.eq_ignore_ascii_case(email));
    }

    pub fn path() -> PathBuf {
        glib::user_config_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("config.toml")
    }

    /// User icon overrides: `~/.config/gmail-native/icons`. On every start the app drops a
    /// `<IconName>.png.inactive` placeholder here for each icon that has no replacement yet;
    /// saving an `<IconName>.svg` (or `.png`) next to it replaces that icon. See
    /// `ui::icons::install_icon_directory`.
    pub fn icons_dir() -> PathBuf {
        glib::user_config_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("icons")
    }

    /// Legacy single-account contacts file; only read as a fallback when an account has no
    /// file of its own yet (see [`Self::contacts_path_for`]).
    pub fn contacts_path() -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("contacts.json")
    }

    /// Legacy single-account snooze file; only read as a fallback (see
    /// [`Self::snooze_path_for`]). Snoozes are kept across sign-out on purpose: the
    /// conversations stay archived, and signing back in must still bring them home.
    pub fn snooze_path() -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("snoozed.json")
    }

    /// An e-mail address made safe to use inside a file name. `@` cannot appear in a
    /// filename, so an address is only ever used after this escaping.
    fn safe_file_stem(account_email: &str) -> String {
        account_email
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// The SQLCipher-encrypted mail cache (`db::open` creates it on first use).
    /// One database per *account*, so switching accounts never mixes mail, and
    /// sign-out can delete exactly the right file.
    pub fn cache_db_path(account_email: &str) -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("cache")
            .join(format!("{}.sqlite3", Self::safe_file_stem(account_email)))
    }

    /// Recipient-completion data of one account. One file per account, so switching
    /// accounts neither mixes nor overwrites them.
    pub fn contacts_path_for(account_email: &str) -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("accounts")
            .join(format!(
                "{}.contacts.json",
                Self::safe_file_stem(account_email)
            ))
    }

    /// Pending snooze wake-ups of one account (kept across sign-out, see [`Self::snooze_path`]).
    pub fn snooze_path_for(account_email: &str) -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("accounts")
            .join(format!(
                "{}.snoozed.json",
                Self::safe_file_stem(account_email)
            ))
    }

    /// The small shared database of profile-photo thumbnails (see `db::profiles`).
    pub fn profiles_db_path() -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("profiles.sqlite3")
    }

    /// Loads the configuration; a missing or broken file yields defaults.
    pub fn load() -> Self {
        match Self::try_load() {
            Ok(config) => config,
            Err(error) => {
                tracing::warn!(%error, "falling back to default configuration");
                Self::default()
            }
        }
    }

    fn try_load() -> Result<Self> {
        match fs::read_to_string(Self::path()) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes atomically (temp file + rename) so a crash cannot truncate the file.
    pub fn save(&self) -> Result<()> {
        // The file lists every signed-in address, so it is owner-only like every other
        // private file here (the default umask would make it world-readable).
        crate::store::write_private(&Self::path(), &toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_oauth_section_is_read_but_never_written_back() {
        let config: Config = toml::from_str(
            "[oauth]\nclient_id = \"a.apps.googleusercontent.com\"\nclient_secret = \"s\"\n",
        )
        .unwrap();
        let client = config.file_oauth_client().unwrap();
        assert_eq!(client.client_secret.as_deref(), Some("s"));

        let mut scrubbed = config.clone();
        scrubbed.oauth = OAuthSettings::default();
        let text = toml::to_string_pretty(&scrubbed).unwrap();
        assert!(!text.contains("oauth"));
        assert!(!text.contains("client_secret"));
        assert!(scrubbed.file_oauth_client().is_none());
    }

    #[test]
    fn debug_output_hides_the_legacy_secret() {
        let mut config = Config::default();
        config.oauth.client_secret = "topsecret".to_owned();
        assert!(!format!("{config:?}").contains("topsecret"));
    }

    #[test]
    fn default_mail_polling_uses_the_responsive_interval() {
        assert_eq!(
            SyncSettings::default().poll_interval(),
            std::time::Duration::from_secs(15)
        );
        assert_eq!(
            SyncSettings::default().background_poll_interval(),
            std::time::Duration::from_secs(5)
        );
        let fast = SyncSettings {
            poll_interval_seconds: 0,
            background_poll_interval_seconds: 1,
            ..SyncSettings::default()
        };
        assert_eq!(fast.poll_interval(), std::time::Duration::from_secs(2));
        assert_eq!(
            fast.background_poll_interval(),
            std::time::Duration::from_secs(2)
        );
    }
}
