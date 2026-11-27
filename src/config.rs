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

/// Bring-your-own Google Cloud project (OAuth client of type "Desktop app").
/// For installed apps Google does not treat the client secret as confidential.
/// `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET` override these values.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuthSettings {
    pub client_id: String,
    pub client_secret: String,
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
    pub oauth: OAuthSettings,
    pub compose: ComposeSettings,
    pub reading_pane: ReadingPane,
    pub inbox: InboxSettings,
    pub notifications: NotifySettings,
    /// Keep running (hidden) after the window is closed, so notifications and snoozed
    /// conversations keep working. Quit from the account menu or with Ctrl+Q.
    pub background: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            density: Density::default(),
            color_scheme: ColorSchemePref::default(),
            sidebar_visible: true,
            account: None,
            oauth: OAuthSettings::default(),
            compose: ComposeSettings::default(),
            reading_pane: ReadingPane::default(),
            inbox: InboxSettings::default(),
            notifications: NotifySettings::default(),
            background: false,
        }
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

impl Config {
    /// The OAuth client to use, or `None` when none is configured yet.
    pub fn oauth_client(&self) -> Option<OAuthClient> {
        let client_id = non_empty_env("GMAIL_NATIVE_CLIENT_ID")
            .unwrap_or_else(|| self.oauth.client_id.trim().to_owned());
        if client_id.is_empty() {
            return None;
        }
        let client_secret = non_empty_env("GMAIL_NATIVE_CLIENT_SECRET")
            .or_else(|| Some(self.oauth.client_secret.trim().to_owned()))
            .filter(|s| !s.is_empty());
        Some(OAuthClient {
            client_id,
            client_secret,
        })
    }

    pub fn path() -> PathBuf {
        glib::user_config_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("config.toml")
    }

    /// Local recipient-completion data (addresses seen in the user's mail).
    pub fn contacts_path() -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("contacts.json")
    }

    /// Pending snooze wake-ups. Kept across sign-out on purpose: the conversations stay
    /// archived, and signing back in must still bring them home.
    pub fn snooze_path() -> PathBuf {
        glib::user_data_dir()
            .join(env!("CARGO_PKG_NAME"))
            .join("snoozed.json")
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
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(self)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}
