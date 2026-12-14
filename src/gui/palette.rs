//! User-editable UI colours, loaded at run time from `ui-colors.toml` next to `config.toml`.
//!
//! The file holds one section per theme (`[light]` and `[dark]`, each with an `[*.icons]`
//! sub-section) and is created with the colours the app currently uses the first time it
//! starts. Edit a value, save, and the running window picks it up within a couple of seconds.
//! Missing keys fall back to the built-in colour, so the file may be trimmed to just the
//! colours you want to change. A file that does not parse is ignored (and logged); the
//! built-in colours stay in use.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use egui::{Color32, Visuals};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const FILE_NAME: &str = "ui-colors.toml";
const POLL_EVERY: Duration = Duration::from_secs(2);

const HEADER: &str = "\
# gmail-native UI colours. Written on first start with the colours the app uses.
# Edit and save: the running app reloads this file by itself.
# Values are \"#rrggbb\" (or \"#rrggbbaa\"). Delete a line to restore its built-in colour.
#   accent      selected items, Compose, buttons
#   glow        no longer used (the category tabs now follow `accent`); kept so old files load
#   unread_dot  dot in front of unread conversations
#   star        starred star
#   link        hyperlinks
#   panel       background of the header, sidebar and lists
#   window      background of dialogs and pop-ups
# [*.icons] colours every icon; `default` is used for icons without their own entry.

";

/// A colour written as `#rrggbb` / `#rrggbbaa` in the file (straight, not premultiplied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hex(pub [u8; 4]);

impl Hex {
    const fn rgb(value: u32) -> Self {
        Hex([(value >> 16) as u8, (value >> 8) as u8, value as u8, 0xff])
    }

    fn from_color(color: Color32) -> Self {
        Hex([color.r(), color.g(), color.b(), color.a()])
    }

    pub fn color(self) -> Color32 {
        let [r, g, b, a] = self.0;
        Color32::from_rgba_unmultiplied(r, g, b, a)
    }

    fn parse(text: &str) -> Option<Self> {
        let digits = text.trim().trim_start_matches('#');
        if !digits.is_ascii() || !(digits.len() == 6 || digits.len() == 8) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        let alpha = if digits.len() == 8 { byte(6)? } else { 0xff };
        Some(Hex([byte(0)?, byte(2)?, byte(4)?, alpha]))
    }
}

impl Serialize for Hex {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let [r, g, b, a] = self.0;
        let text = if a == 0xff {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        };
        serializer.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Hex::parse(&text).ok_or_else(|| {
            D::Error::custom(format!(
                "invalid colour {text:?}, expected #rrggbb or #rrggbbaa"
            ))
        })
    }
}

/// Colours of the icons, by meaning.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct IconColors {
    pub default: Hex,
    // Sidebar mailboxes.
    pub inbox: Hex,
    pub starred: Hex,
    pub snoozed: Hex,
    pub sent: Hex,
    pub drafts: Hex,
    pub important: Hex,
    pub all_mail: Hex,
    pub spam: Hex,
    pub trash: Hex,
    pub label: Hex,
    // Inbox tabs.
    pub primary: Hex,
    pub promotions: Hex,
    pub social: Hex,
    pub updates: Hex,
    pub forums: Hex,
    // Toolbars and buttons.
    pub archive: Hex,
    pub refresh: Hex,
    pub reply: Hex,
    pub forward: Hex,
    pub attach: Hex,
    pub download: Hex,
    pub settings: Hex,
    pub search: Hex,
    pub menu: Hex,
    pub more: Hex,
    pub back: Hex,
}

/// Everything that is coloured in one theme.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Palette {
    pub accent: Hex,
    /// Unused since the tab glow was removed; still read and written so existing
    /// `ui-colors.toml` files keep loading.
    #[allow(dead_code)]
    pub glow: Hex,
    pub unread_dot: Hex,
    pub star: Hex,
    pub link: Hex,
    pub panel: Hex,
    pub window: Hex,
    // Keep last: TOML needs plain values before sub-tables.
    pub icons: IconColors,
}

impl Palette {
    pub fn light() -> Self {
        let visuals = Visuals::light();
        Palette {
            accent: Hex::rgb(0xc5221f),
            glow: Hex::rgb(0xd93025),
            unread_dot: Hex::rgb(0x1a73e8),
            star: Hex::rgb(0xf4b400),
            link: Hex::rgb(0x1a73e8),
            panel: Hex::from_color(visuals.panel_fill),
            window: Hex::from_color(visuals.window_fill),
            icons: IconColors {
                default: Hex::from_color(visuals.widgets.inactive.fg_stroke.color),
                inbox: Hex::rgb(0xd93025),
                starred: Hex::rgb(0xf4b400),
                snoozed: Hex::rgb(0xe8710a),
                sent: Hex::rgb(0x1a73e8),
                drafts: Hex::rgb(0x129eaf),
                important: Hex::rgb(0xf9ab00),
                all_mail: Hex::rgb(0x5f6368),
                spam: Hex::rgb(0xd93025),
                trash: Hex::rgb(0x5f6368),
                label: Hex::rgb(0x188038),
                primary: Hex::rgb(0xd93025),
                promotions: Hex::rgb(0x188038),
                social: Hex::rgb(0x1a73e8),
                updates: Hex::rgb(0xe8710a),
                forums: Hex::rgb(0x9334e6),
                archive: Hex::rgb(0x188038),
                refresh: Hex::rgb(0x1a73e8),
                reply: Hex::rgb(0x1a73e8),
                forward: Hex::rgb(0x1a73e8),
                attach: Hex::rgb(0x9334e6),
                download: Hex::rgb(0x188038),
                settings: Hex::rgb(0x5f6368),
                search: Hex::rgb(0x5f6368),
                menu: Hex::rgb(0x5f6368),
                more: Hex::rgb(0x5f6368),
                back: Hex::rgb(0x5f6368),
            },
        }
    }

    pub fn dark() -> Self {
        let visuals = Visuals::dark();
        Palette {
            accent: Hex::rgb(0xf28b82),
            glow: Hex::rgb(0xf28b82),
            unread_dot: Hex::rgb(0x8ab4f8),
            star: Hex::rgb(0xfdd663),
            link: Hex::rgb(0x8ab4f8),
            panel: Hex::from_color(visuals.panel_fill),
            window: Hex::from_color(visuals.window_fill),
            icons: IconColors {
                default: Hex::from_color(visuals.widgets.inactive.fg_stroke.color),
                inbox: Hex::rgb(0xf28b82),
                starred: Hex::rgb(0xfdd663),
                snoozed: Hex::rgb(0xfcad70),
                sent: Hex::rgb(0x8ab4f8),
                drafts: Hex::rgb(0x78d9ec),
                important: Hex::rgb(0xfdd663),
                all_mail: Hex::rgb(0xbdc1c6),
                spam: Hex::rgb(0xf28b82),
                trash: Hex::rgb(0xbdc1c6),
                label: Hex::rgb(0x81c995),
                primary: Hex::rgb(0xf28b82),
                promotions: Hex::rgb(0x81c995),
                social: Hex::rgb(0x8ab4f8),
                updates: Hex::rgb(0xfcad70),
                forums: Hex::rgb(0xc58af9),
                archive: Hex::rgb(0x81c995),
                refresh: Hex::rgb(0x8ab4f8),
                reply: Hex::rgb(0x8ab4f8),
                forward: Hex::rgb(0x8ab4f8),
                attach: Hex::rgb(0xc58af9),
                download: Hex::rgb(0x81c995),
                settings: Hex::rgb(0xbdc1c6),
                search: Hex::rgb(0xbdc1c6),
                menu: Hex::rgb(0xbdc1c6),
                more: Hex::rgb(0xbdc1c6),
                back: Hex::rgb(0xbdc1c6),
            },
        }
    }
}

/// The whole file.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct UiColors {
    pub light: Palette,
    pub dark: Palette,
}

impl Default for UiColors {
    fn default() -> Self {
        UiColors {
            light: Palette::light(),
            dark: Palette::dark(),
        }
    }
}

struct State {
    colors: UiColors,
    modified: Option<SystemTime>,
    checked: Instant,
}

static STATE: OnceLock<RwLock<State>> = OnceLock::new();
static DARK: AtomicBool = AtomicBool::new(false);

fn state() -> &'static RwLock<State> {
    STATE.get_or_init(|| {
        let path = path();
        let colors = load_or_create(&path);
        RwLock::new(State {
            colors,
            modified: modified(&path),
            checked: Instant::now(),
        })
    })
}

pub fn path() -> PathBuf {
    crate::platform::config_dir().join(FILE_NAME)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Reads the file (writing it with the current colours when it does not exist yet).
fn load_or_create(path: &Path) -> UiColors {
    if !path.exists() {
        write_defaults(path);
        return UiColors::default();
    }
    read(path).unwrap_or_default()
}

fn write_defaults(path: &Path) {
    let Ok(body) = toml::to_string_pretty(&UiColors::default()) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = std::fs::write(path, format!("{HEADER}{body}")) {
        tracing::warn!(%error, path = %path.display(), "could not write the UI colour file");
    }
}

/// Parses the file on top of the built-in colours, so absent keys keep their defaults.
fn read(path: &Path) -> Option<UiColors> {
    let text = std::fs::read_to_string(path).ok()?;
    let user: toml::Value = match toml::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "ui-colors.toml is not valid TOML; using built-in colours");
            return None;
        }
    };
    let mut merged = toml::Value::try_from(UiColors::default()).ok()?;
    merge(&mut merged, user);
    match merged.try_into::<UiColors>() {
        Ok(colors) => Some(colors),
        Err(error) => {
            tracing::warn!(%error, "ui-colors.toml has a bad value; using built-in colours");
            None
        }
    }
}

fn merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(base), toml::Value::Table(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(slot) => merge(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (slot, value) => *slot = value,
    }
}

/// Loads the colours now (creating the file on first start).
pub fn init() {
    let _ = state();
}

/// Records which theme is showing; call once per frame before drawing.
pub fn set_dark(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// Reloads the file when it changed on disk. Returns true when the colours changed.
pub fn reload_if_changed() -> bool {
    let lock = state();
    {
        let Ok(mut guard) = lock.write() else {
            return false;
        };
        if guard.checked.elapsed() < POLL_EVERY {
            return false;
        }
        guard.checked = Instant::now();
    }
    let path = path();
    let stamp = modified(&path);
    let Ok(mut guard) = lock.write() else {
        return false;
    };
    if stamp == guard.modified {
        return false;
    }
    guard.modified = stamp;
    if let Some(colors) = read(&path) {
        guard.colors = colors;
        return true;
    }
    false
}

/// The colours of the given theme.
pub fn palette_for(dark: bool) -> Palette {
    let guard = state().read().unwrap_or_else(|e| e.into_inner());
    if dark {
        guard.colors.dark
    } else {
        guard.colors.light
    }
}

/// The colours of the theme being shown.
pub fn active() -> Palette {
    palette_for(DARK.load(Ordering::Relaxed))
}
