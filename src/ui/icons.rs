//! Every icon the UI uses, as one typed [`Icon`] enum.
//!
//! Nothing is embedded in the binary and no network/API call is involved: icons are
//! symbolic icon names resolved by GTK from the system theme (Adwaita), so they follow
//! light/dark mode and the accent colour for free. The Gmail API only supplies *keys*
//! (label ids, MIME types, file names); [`for_gmail_label_id`], [`for_label`] and
//! [`for_attachment`] map those keys to an [`Icon`].
//!
//! # Replacing an icon
//!
//! Drop `<icon-name>.svg` (or `.png`) into an icon directory, e.g.
//! `~/.local/share/gmail-native/icons/starred-symbolic.svg`. Directories are scanned once
//! by [`install_icon_directory`], in this order (first match wins, `.svg` beats `.png`):
//!
//! 1. `$GMAIL_NATIVE_ICON_DIR`
//! 2. `$XDG_DATA_HOME/gmail-native/icons` (default `~/.local/share/gmail-native/icons`)
//! 3. `<source tree>/data/icons` (development)
//! 4. `/usr/share/gmail-native/icons` (installed)
//!
//! A file named exactly like the icon (`starred-symbolic.svg`) is a *symbolic* icon: GTK
//! recolours it to the theme's foreground, so it must be drawn with fills. A **full-colour**
//! icon (such as the bundled pack in `data/icons`) must be saved *without* the `-symbolic`
//! suffix (`starred.svg`): the loader accepts that name for the same icon, and GTK then
//! leaves its colours alone. An exact-name file wins over the plain one. Overrides apply to
//! icons created through [`Icon::gicon`] / [`Icon::image`] / [`Icon::set_on`]. The plain
//! `&str` constants below are kept for older call sites and resolve through the theme only.
//! A name without a file falls back to the theme, and to [`Icon::fallback`] if the theme
//! lacks it.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, gio};

use crate::models::label::{Category, Label, LabelKind, SystemLabel};

/// Ignore absurdly large override files instead of handing them to the SVG/PNG loaders.
const MAX_OVERRIDE_BYTES: u64 = 2 * 1024 * 1024;

/// Defines [`Icon`], [`Icon::ALL`] and [`Icon::name`] from a single list, so a variant, its
/// theme name and the "all icons" slice can never drift apart.
macro_rules! define_icons {
    ($( $(#[$doc:meta])* $variant:ident => $name:literal, )*) => {
        /// A UI icon. [`Icon::name`] is the GTK icon name and the override file stem.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon {
            $( $(#[$doc])* $variant, )*
        }

        impl Icon {
            /// Every icon, e.g. to list overridable names or to preload them.
            pub const ALL: &'static [Icon] = &[ $( Icon::$variant, )* ];

            /// GTK icon name; also the file stem for overrides (`<name>.svg`).
            pub const fn name(self) -> &'static str {
                match self {
                    $( Icon::$variant => $name, )*
                }
            }
        }
    };
}

define_icons! {
    // --- window chrome ---------------------------------------------------
    Sidebar => "sidebar-show-symbolic",
    Settings => "emblem-system-symbolic",
    Menu => "open-menu-symbolic",
    MoreVertical => "view-more-symbolic",
    MoreHorizontal => "view-more-horizontal-symbolic",
    Search => "edit-find-symbolic",
    ClearSearch => "edit-clear-symbolic",
    Close => "window-close-symbolic",
    Add => "list-add-symbolic",
    Check => "object-select-symbolic",
    Refresh => "view-refresh-symbolic",
    Previous => "go-previous-symbolic",
    Next => "go-next-symbolic",
    ExpandMore => "pan-down-symbolic",
    ExpandLess => "pan-up-symbolic",
    CheckboxOff => "checkbox-symbolic",
    CheckboxOn => "checkbox-checked-symbolic",

    // --- mailboxes (Gmail's fixed sidebar entries) ------------------------
    Inbox => "mail-unread-symbolic",
    StarOn => "starred-symbolic",
    StarOff => "non-starred-symbolic",
    Snooze => "alarm-symbolic",
    Send => "mail-send-symbolic",
    Draft => "document-edit-symbolic",
    Important => "emblem-important-symbolic",
    AllMail => "folder-symbolic",
    Spam => "mail-mark-junk-symbolic",
    Trash => "user-trash-symbolic",
    Label => "tag-symbolic",

    // --- inbox category tabs ----------------------------------------------
    Social => "system-users-symbolic",
    Updates => "dialog-information-symbolic",
    Forums => "mail-replied-symbolic",
    Promotions => "emblem-favorite-symbolic",

    // --- message actions ----------------------------------------------------
    Compose => "mail-message-new-symbolic",
    Reply => "mail-reply-sender-symbolic",
    ReplyAll => "mail-reply-all-symbolic",
    Forward => "mail-forward-symbolic",
    Archive => "mail-archive-symbolic",
    MarkRead => "mail-read-symbolic",
    MarkUnread => "mail-mark-unread-symbolic",
    NotSpam => "mail-mark-notjunk-symbolic",
    MoveTo => "go-jump-symbolic",
    Print => "document-print-symbolic",
    Download => "folder-download-symbolic",
    Save => "document-save-symbolic",
    Undo => "edit-undo-symbolic",
    Redo => "edit-redo-symbolic",
    Copy => "edit-copy-symbolic",

    // --- attachments / file types --------------------------------------------
    Attachment => "mail-attachment-symbolic",
    FileGeneric => "text-x-generic-symbolic",
    FileImage => "image-x-generic-symbolic",
    FileAudio => "audio-x-generic-symbolic",
    FileVideo => "video-x-generic-symbolic",
    FileArchive => "package-x-generic-symbolic",
    FileDocument => "x-office-document-symbolic",
    FileSpreadsheet => "x-office-spreadsheet-symbolic",
    FilePresentation => "x-office-presentation-symbolic",
    FileCalendar => "x-office-calendar-symbolic",
    FileCode => "text-x-script-symbolic",

    // --- accounts and status ----------------------------------------------------
    Account => "avatar-default-symbolic",
    SignOut => "system-log-out-symbolic",
    Offline => "network-offline-symbolic",
    Info => "help-about-symbolic",
    Notifications => "preferences-system-notifications-symbolic",
    Warning => "dialog-warning-symbolic",
    Error => "dialog-error-symbolic",
}

impl Icon {
    /// Second-choice theme name, tried when the first is missing from the user's icon theme
    /// (Adwaita has no archive or unread-toggle glyph, for instance).
    pub const fn fallback(self) -> Option<&'static str> {
        match self {
            Icon::Archive => Some("folder-download-symbolic"),
            Icon::MarkUnread => Some("mail-unread-symbolic"),
            Icon::Snooze => Some("preferences-system-time-symbolic"),
            Icon::Forward => Some("go-next-symbolic"),
            Icon::MoveTo => Some("folder-symbolic"),
            Icon::NotSpam => Some("emblem-ok-symbolic"),
            Icon::Spam => Some("dialog-warning-symbolic"),
            Icon::MarkRead => Some("emblem-ok-symbolic"),
            Icon::FileCalendar => Some("appointment-soon-symbolic"),
            Icon::FileCode => Some("text-x-generic-symbolic"),
            Icon::SignOut => Some("application-exit-symbolic"),
            Icon::Promotions => Some("tag-symbolic"),
            Icon::Notifications => Some("dialog-information-symbolic"),
            _ => None,
        }
    }

    /// The icon as a `GIcon`: the user's override file when one exists, otherwise a themed
    /// icon that tries [`Icon::name`] and then [`Icon::fallback`].
    pub fn gicon(self) -> gio::Icon {
        if let Some(path) = override_file(self.name()) {
            return gio::FileIcon::new(&gio::File::for_path(path)).upcast();
        }
        match self.fallback() {
            Some(fallback) => gio::ThemedIcon::from_names(&[self.name(), fallback]).upcast(),
            None => gio::ThemedIcon::new(self.name()).upcast(),
        }
    }

    /// A new `gtk::Image` showing this icon.
    pub fn image(self) -> gtk::Image {
        gtk::Image::from_gicon(&self.gicon())
    }

    /// Show this icon in an existing image (for recycled list rows and toggles).
    pub fn set_on(self, image: &gtk::Image) {
        image.set_from_gicon(&self.gicon());
    }

    /// Filled or outlined star.
    pub const fn star(starred: bool) -> Icon {
        if starred {
            Icon::StarOn
        } else {
            Icon::StarOff
        }
    }

    pub const fn for_system_label(label: SystemLabel) -> Icon {
        match label {
            SystemLabel::Inbox => Icon::Inbox,
            SystemLabel::Starred => Icon::StarOn,
            SystemLabel::Snoozed => Icon::Snooze,
            SystemLabel::Sent => Icon::Send,
            SystemLabel::Drafts => Icon::Draft,
            SystemLabel::Important => Icon::Important,
            SystemLabel::AllMail => Icon::AllMail,
            SystemLabel::Spam => Icon::Spam,
            SystemLabel::Trash => Icon::Trash,
        }
    }

    pub const fn for_category(category: Category) -> Icon {
        match category {
            Category::Primary => Icon::Inbox,
            Category::Promotions => Icon::Promotions,
            Category::Social => Icon::Social,
            Category::Updates => Icon::Updates,
            Category::Forums => Icon::Forums,
        }
    }
}

// ---- legacy `&str` names (existing call sites) ----------------------------------------

pub const APP_LOGO: &str = Icon::Inbox.name();
pub const SIDEBAR: &str = Icon::Sidebar.name();
pub const SETTINGS: &str = Icon::Settings.name();
pub const COMPOSE: &str = Icon::Compose.name();
pub const LABEL: &str = Icon::Label.name();
pub const REFRESH: &str = Icon::Refresh.name();
pub const PREVIOUS: &str = Icon::Previous.name();
pub const NEXT: &str = Icon::Next.name();
pub const STAR_ON: &str = Icon::StarOn.name();
pub const STAR_OFF: &str = Icon::StarOff.name();
pub const ATTACHMENT: &str = Icon::Attachment.name();
pub const ERROR: &str = Icon::Error.name();

pub fn system_label(label: SystemLabel) -> &'static str {
    Icon::for_system_label(label).name()
}

pub fn category(category: Category) -> &'static str {
    Icon::for_category(category).name()
}

// ---- mapping Gmail API data to icons ---------------------------------------------------

/// Icon for a Gmail label id such as `INBOX` or `CATEGORY_SOCIAL`. `None` for ids without a
/// dedicated glyph (user labels like `Label_12`, `CHAT`, ...).
pub fn for_gmail_label_id(id: &str) -> Option<Icon> {
    Some(match id {
        "INBOX" | "UNREAD" | "CATEGORY_PERSONAL" => Icon::Inbox,
        "STARRED" => Icon::StarOn,
        "SENT" => Icon::Send,
        "DRAFT" => Icon::Draft,
        "IMPORTANT" => Icon::Important,
        "SPAM" => Icon::Spam,
        "TRASH" => Icon::Trash,
        "CATEGORY_PROMOTIONS" => Icon::Promotions,
        "CATEGORY_SOCIAL" => Icon::Social,
        "CATEGORY_UPDATES" => Icon::Updates,
        "CATEGORY_FORUMS" => Icon::Forums,
        _ => return None,
    })
}

/// Icon for a label from `users.labels.list`: system labels get their own glyph, everything
/// else the generic tag.
pub fn for_label(label: &Label) -> Icon {
    match label.kind {
        LabelKind::System => for_gmail_label_id(label.id.as_str()).unwrap_or(Icon::Label),
        LabelKind::User => Icon::Label,
    }
}

/// Icon for an attachment. The MIME type from the message part is trusted first; generic
/// types (`application/octet-stream`, which Gmail often reports) fall back to the extension.
pub fn for_attachment(filename: &str, mime_type: Option<&str>) -> Icon {
    mime_type
        .and_then(icon_for_mime)
        .or_else(|| extension(filename).and_then(icon_for_extension))
        .unwrap_or(Icon::FileGeneric)
}

fn icon_for_mime(mime: &str) -> Option<Icon> {
    // Drop parameters ("text/plain; charset=utf-8") and compare case-insensitively.
    let essence = mime.split(';').next()?.trim().to_ascii_lowercase();
    let (kind, subtype) = essence.split_once('/')?;
    let icon = match (kind, subtype) {
        ("image", _) => Icon::FileImage,
        ("audio", _) => Icon::FileAudio,
        ("video", _) => Icon::FileVideo,
        ("text", "calendar") | ("application", "ics") => Icon::FileCalendar,
        ("text", "html" | "css" | "xml" | "javascript" | "x-python" | "x-shellscript")
        | ("application", "json" | "xml" | "javascript" | "x-sh" | "toml" | "yaml") => {
            Icon::FileCode
        }
        ("text", "plain" | "markdown" | "csv" | "rtf" | "richtext") => Icon::FileGeneric,
        ("application", "pdf" | "msword" | "rtf") => Icon::FileDocument,
        ("application", s)
            if s.contains("wordprocessingml") || s.ends_with("opendocument.text") =>
        {
            Icon::FileDocument
        }
        ("application", s)
            if s.contains("spreadsheetml")
                || s.ends_with("ms-excel")
                || s.ends_with("opendocument.spreadsheet") =>
        {
            Icon::FileSpreadsheet
        }
        ("application", s)
            if s.contains("presentationml")
                || s.ends_with("ms-powerpoint")
                || s.ends_with("opendocument.presentation") =>
        {
            Icon::FilePresentation
        }
        (
            "application",
            "zip" | "gzip" | "x-gzip" | "x-tar" | "x-7z-compressed" | "x-rar-compressed"
            | "vnd.rar" | "x-bzip2" | "x-xz" | "zstd" | "x-zip-compressed",
        ) => Icon::FileArchive,
        _ => return None,
    };
    Some(icon)
}

/// Last extension of `filename`, without allocating. Hidden files (`.bashrc`) have none.
fn extension(filename: &str) -> Option<&str> {
    let (stem, ext) = filename.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then_some(ext)
}

/// Icon for a file extension (no leading dot, any case). `None` when unknown.
fn icon_for_extension(ext: &str) -> Option<Icon> {
    let is = |list: &[&str]| list.iter().any(|e| ext.eq_ignore_ascii_case(e));
    Some(
        if is(&[
            "png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico", "tif", "tiff", "heic",
        ]) {
            Icon::FileImage
        } else if is(&["mp3", "flac", "wav", "ogg", "m4a", "opus", "aac"]) {
            Icon::FileAudio
        } else if is(&["mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v"]) {
            Icon::FileVideo
        } else if is(&["zip", "tar", "gz", "tgz", "xz", "bz2", "7z", "rar", "zst"]) {
            Icon::FileArchive
        } else if is(&["pdf", "doc", "docx", "odt", "rtf", "pages"]) {
            Icon::FileDocument
        } else if is(&["xls", "xlsx", "ods", "numbers", "csv", "tsv"]) {
            Icon::FileSpreadsheet
        } else if is(&["ppt", "pptx", "odp", "key"]) {
            Icon::FilePresentation
        } else if is(&["ics", "ical", "vcs"]) {
            Icon::FileCalendar
        } else if is(&[
            "rs", "c", "h", "cpp", "py", "js", "ts", "json", "toml", "yaml", "yml", "html", "css",
            "sh", "go", "java", "xml",
        ]) {
            Icon::FileCode
        } else if is(&["txt", "md", "log", "ini", "conf", "cfg", "eml"]) {
            Icon::FileGeneric
        } else {
            return None;
        },
    )
}

// ---- icon overrides -------------------------------------------------------------------------

/// Icon name -> override file, built once by [`install_icon_directory`].
static OVERRIDES: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();

/// Override file for `name`, if the user or packager provided one.
fn override_file(name: &str) -> Option<&'static Path> {
    lookup(OVERRIDES.get()?, name)
}

/// Exact name first, then the name without `-symbolic` (how full-colour icons are saved).
fn lookup<'a>(files: &'a HashMap<String, PathBuf>, name: &str) -> Option<&'a Path> {
    files
        .get(name)
        .or_else(|| {
            name.strip_suffix("-symbolic")
                .and_then(|plain| files.get(plain))
        })
        .map(PathBuf::as_path)
}

/// Directories searched for overrides, highest priority first (see the module docs).
fn icon_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(4);
    if let Some(dir) = std::env::var_os("GMAIL_NATIVE_ICON_DIR").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(data) = user_data_dir() {
        dirs.push(data.join("gmail-native").join("icons"));
    }
    dirs.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/icons"
    )));
    dirs.push(PathBuf::from("/usr/share/gmail-native/icons"));
    dirs
}

/// `$XDG_DATA_HOME`, or `~/.local/share`. XDG requires the variable to be an absolute path.
fn user_data_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
}

/// Collect `<name>.svg|png` files of one directory. `.svg` wins over `.png` within the
/// directory; entries already present in `found` (from a higher-priority directory) win.
fn scan_directory(dir: &Path, found: &mut HashMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut local: HashMap<String, (bool, PathBuf)> = HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let (Some(stem), Some(ext)) = (
            path.file_stem().and_then(|s| s.to_str()),
            path.extension().and_then(|e| e.to_str()),
        ) else {
            continue;
        };
        let is_svg = ext.eq_ignore_ascii_case("svg");
        if !is_svg && !ext.eq_ignore_ascii_case("png") {
            continue;
        }
        // `fs::metadata` follows symlinks, so a linked icon file is accepted.
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_OVERRIDE_BYTES => {}
            _ => continue,
        }
        match local.get(stem) {
            Some((existing_is_svg, _)) if *existing_is_svg || !is_svg => {}
            _ => {
                local.insert(stem.to_owned(), (is_svg, path));
            }
        }
    }
    for (name, (_, path)) in local {
        found.entry(name).or_insert(path);
    }
}

/// Scan the icon directories once and register them with GTK's icon theme (which also makes
/// a `hicolor/` layout inside them work). Call after GTK is initialised and before the first
/// window is built; later calls are ignored.
pub fn install_icon_directory() {
    let dirs: Vec<PathBuf> = icon_directories()
        .into_iter()
        .filter(|dir| dir.is_dir())
        .collect();

    let mut overrides = HashMap::new();
    for dir in &dirs {
        scan_directory(dir, &mut overrides);
    }

    match gdk::Display::default() {
        Some(display) => {
            let theme = gtk::IconTheme::for_display(&display);
            for dir in &dirs {
                theme.add_search_path(dir);
            }
        }
        None => tracing::warn!("no display available; icon search paths not registered"),
    }

    if dirs.is_empty() {
        tracing::debug!("no icon directory found; using the system icon theme");
    } else {
        tracing::info!(
            directories = dirs.len(),
            overrides = overrides.len(),
            "icon directories registered"
        );
    }
    let _ = OVERRIDES.set(overrides);
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn icon_names_are_unique_and_symbolic() {
        let mut seen = HashSet::new();
        for icon in Icon::ALL {
            assert!(icon.name().ends_with("-symbolic"), "{:?}", icon);
            assert!(seen.insert(icon.name()), "duplicate name {}", icon.name());
        }
    }

    #[test]
    fn colour_icons_saved_without_the_symbolic_suffix_are_found() {
        let mut files = HashMap::new();
        files.insert("starred".to_owned(), PathBuf::from("/icons/starred.svg"));
        assert_eq!(
            lookup(&files, "starred-symbolic"),
            Some(Path::new("/icons/starred.svg"))
        );
        // An exact (symbolic) file wins over the plain one.
        files.insert(
            "starred-symbolic".to_owned(),
            PathBuf::from("/icons/starred-symbolic.svg"),
        );
        assert_eq!(
            lookup(&files, "starred-symbolic"),
            Some(Path::new("/icons/starred-symbolic.svg"))
        );
        assert_eq!(lookup(&files, "alarm-symbolic"), None);
        assert_eq!(
            lookup(&files, "starred"),
            Some(Path::new("/icons/starred.svg"))
        );
    }

    #[test]
    fn every_system_label_and_category_has_an_icon() {
        for label in SystemLabel::SIDEBAR {
            assert!(!system_label(label).is_empty());
        }
        for category in Category::DEFAULT_TABS {
            assert!(!self::category(category).is_empty());
        }
    }

    #[test]
    fn gmail_label_ids_map() {
        assert_eq!(for_gmail_label_id("SENT"), Some(Icon::Send));
        assert_eq!(for_gmail_label_id("CATEGORY_SOCIAL"), Some(Icon::Social));
        assert_eq!(for_gmail_label_id("Label_12"), None);
    }

    #[test]
    fn attachments_prefer_mime_then_extension() {
        assert_eq!(for_attachment("a.bin", Some("image/png")), Icon::FileImage);
        assert_eq!(
            for_attachment("report.PDF", Some("application/octet-stream")),
            Icon::FileDocument
        );
        assert_eq!(for_attachment("data.xlsx", None), Icon::FileSpreadsheet);
        assert_eq!(
            for_attachment("invite", Some("text/calendar; method=REQUEST")),
            Icon::FileCalendar
        );
        assert_eq!(for_attachment(".bashrc", None), Icon::FileGeneric);
        assert_eq!(for_attachment("backup.tar.xz", None), Icon::FileArchive);
    }
}
