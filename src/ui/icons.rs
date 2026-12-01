//! Every icon the UI uses, as one typed [`Icon`] enum.
//!
//! Nothing is embedded in the binary and no network/API call is involved: icons are
//! symbolic icon names resolved by GTK from the system theme (Adwaita), unless a file
//! replaces them. The Gmail API only supplies *keys* (label ids, MIME types, file names);
//! [`for_gmail_label_id`], [`for_label`] and [`for_attachment`] map those keys to an [`Icon`].
//!
//! # Replacing an icon (the config-folder way)
//!
//! On start-up [`install_icon_directory`] fills `~/.config/gmail-native/icons/` with
//! one shell per icon, named after the icon's Rust variant. A shell holds the icon's current
//! artwork as SVG text (the bundled pack, else the system theme's glyph, else a template):
//!
//! ```text
//! ~/.config/gmail-native/icons/Inbox.png.inactive
//! ~/.config/gmail-native/icons/StarOn.png.inactive
//! ~/.config/gmail-native/icons/Compose.png.inactive
//! ```
//!
//! To edit one, rename `Inbox.png.inactive` to `Inbox.svg` (any colours) and change it, or
//! save a real PNG as `Inbox.png`, and restart the app. A shell is created only when
//! *neither* `<Name>.svg` nor `<Name>.png` exists, and your own files are never overwritten
//! (a shell that is still empty, from an older version, is filled in), so your work is safe
//! across updates.
//! A file that is not really an SVG/PNG is ignored and the built-in icon stays.
//!
//! Files are used as full-colour images (they are not recoloured by the theme), so a
//! colourful SVG stays colourful.
//!
//! # Other icon directories (packagers, development)
//!
//! Scanned once by [`install_icon_directory`], highest priority first, `.svg` beating `.png`:
//!
//! 1. `~/.config/gmail-native/icons` (`<IconName>.svg|png`, described above)
//! 2. `$GMAIL_NATIVE_ICON_DIR`
//! 3. `$XDG_DATA_HOME/gmail-native/icons` (default `~/.local/share/gmail-native/icons`)
//! 4. `<directory of the executable>/data/icons` and `<prefix>/share/gmail-native/icons`
//!    (an unpacked release tarball, a `--prefix` install)
//! 5. `<source tree>/data/icons` (development; the path of the machine that built the binary)
//! 6. `/usr/share/gmail-native/icons` and `$XDG_DATA_DIRS/gmail-native/icons` (installed)
//! 7. `$XDG_CACHE_HOME/gmail-native/bundled-icons`: the pack that is compiled into the
//!    binary (`ui::bundled_icons`), unpacked at start-up. This is what makes a binary built
//!    on another machine show its icons, including the application logo by the avatar.
//!
//! Directories 2-7 use *theme names*: `starred-symbolic.svg` is a symbolic icon that GTK
//! recolours to the theme's foreground; a full-colour icon (such as the bundled pack in
//! `data/icons`) is saved *without* the `-symbolic` suffix (`starred.svg`) and the loader
//! accepts that name for the same icon. An exact-name file wins over the plain one. A name
//! without a file falls back to the theme, and to [`Icon::fallback`] if the theme lacks it.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, gio, glib};

use super::bundled_icons;
use crate::models::label::{Category, Label, LabelKind, SystemLabel};

/// Ignore absurdly large override files instead of handing them to the SVG/PNG loaders.
const MAX_OVERRIDE_BYTES: u64 = 2 * 1024 * 1024;

/// Defines [`Icon`], [`Icon::ALL`] and [`Icon::name`] from a single list, so a variant, its
/// theme name and the "all icons" slice can never drift apart.
macro_rules! define_icons {
    ($( $(#[$doc:meta])* $variant:ident => $name:literal, )*) => {
        /// A UI icon. Some Gmail actions have catalogue entries before their controls are
        /// wired into the current UI; retain those names without suppressing lints elsewhere.
        #[allow(dead_code)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon {
            $( $(#[$doc])* $variant, )*
        }

        impl Icon {
            /// Every icon, e.g. to list overridable names or to preload them.
            #[allow(dead_code)]
            pub const ALL: &'static [Icon] = &[ $( Icon::$variant, )* ];

            /// File stem used in the user's icon folder: the variant's own name, e.g.
            /// `StarOn` for `StarOn.svg` / `StarOn.png.inactive`. Stable and case-sensitive.
            pub const fn stem(self) -> &'static str {
                match self {
                    $( Icon::$variant => stringify!($variant), )*
                }
            }

            /// GTK icon name, which is also the file stem of bundled theme-name overrides
            /// (`<name>.svg`).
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

// ---- mapping Gmail API data to icons ---------------------------------------------------

/// Icon for a Gmail label id such as `INBOX` or `CATEGORY_SOCIAL`. `None` for ids without a
/// dedicated glyph (user labels like `Label_12`, `CHAT`, ...).
#[allow(dead_code)] // Useful for mapping Gmail label IDs in label-oriented UI components.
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
#[allow(dead_code)] // Kept for Gmail label rows that need system-label-specific glyphs.
pub fn for_label(label: &Label) -> Icon {
    match label.kind {
        LabelKind::System => for_gmail_label_id(label.id.as_str()).unwrap_or(Icon::Label),
        LabelKind::User => Icon::Label,
    }
}

/// Icon for an attachment. The MIME type from the message part is trusted first; generic
/// types (`application/octet-stream`, which Gmail often reports) fall back to the extension.
#[allow(dead_code)] // Used when attachment rows expose MIME-aware file icons.
pub fn for_attachment(filename: &str, mime_type: Option<&str>) -> Icon {
    mime_type
        .and_then(icon_for_mime)
        .or_else(|| extension(filename).and_then(icon_for_extension))
        .unwrap_or(Icon::FileGeneric)
}

#[allow(dead_code)] // Retained for Gmail attachment-type icon mapping.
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
#[allow(dead_code)] // Retained for Gmail attachment-type icon mapping.
fn extension(filename: &str) -> Option<&str> {
    let (stem, ext) = filename.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then_some(ext)
}

/// Icon for a file extension (no leading dot, any case). `None` when unknown.
#[allow(dead_code)] // Retained for Gmail attachment-type icon mapping.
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

/// Where [`unpack_bundled_pack`] put the embedded icons (set once by [`install_icon_directory`]).
static BUNDLED_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Theme-name directories searched for overrides, highest priority first (see the module
/// docs). The user's config folder is handled separately: it is keyed by [`Icon::stem`].
fn icon_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(8);
    if let Some(dir) = std::env::var_os("GMAIL_NATIVE_ICON_DIR").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(data) = user_data_dir() {
        dirs.push(data.join("gmail-native").join("icons"));
    }
    // Next to the executable: an unpacked release tarball (`gmail-native` + `data/icons`) or
    // a prefix install (`bin/gmail-native` + `share/gmail-native/icons`). A compile-time
    // path below cannot be right for a binary that was built on another machine.
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        dirs.push(exe_dir.join("data").join("icons"));
        if let Some(prefix) = exe_dir.parent() {
            dirs.push(prefix.join("share").join("gmail-native").join("icons"));
        }
    }
    dirs.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/icons"
    )));
    dirs.push(PathBuf::from("/usr/share/gmail-native/icons"));
    if let Some(system) = std::env::var_os("XDG_DATA_DIRS") {
        dirs.extend(
            std::env::split_paths(&system)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("gmail-native").join("icons")),
        );
    }
    // Last, so any real directory above wins: the pack compiled into the binary.
    if let Some(Some(bundled)) = BUNDLED_DIR.get() {
        dirs.push(bundled.clone());
    }
    dirs
}

/// Writes the compiled-in pack (`ui::bundled_icons`) below `$XDG_CACHE_HOME/gmail-native`, laid
/// out like an icon theme base directory, so GTK's icon theme (the application logo is looked
/// up by name) and [`scan_directory`] can use it. Files that already have the right content
/// are not touched. Returns `None` when the cache directory cannot be written.
fn unpack_bundled_pack(base: &Path) -> Option<PathBuf> {
    let dir = base.join("gmail-native").join("bundled-icons");
    let app_dir = dir.join("hicolor").join("scalable").join("apps");
    fs::create_dir_all(&app_dir).ok()?;
    let write_if_changed = |path: PathBuf, text: &str| {
        if fs::read_to_string(&path).ok().as_deref() != Some(text) {
            if let Err(error) = fs::write(&path, text) {
                tracing::debug!(%error, file = %path.display(), "could not unpack a bundled icon");
            }
        }
    };
    for (stem, text) in bundled_icons::ICONS {
        write_if_changed(dir.join(format!("{stem}.svg")), text);
    }
    write_if_changed(
        app_dir.join(format!("{}.svg", bundled_icons::APP_ICON_NAME)),
        bundled_icons::APP_ICON,
    );
    Some(dir)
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

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Cheap sanity check so a placeholder that was renamed to `.png` without real artwork (or
/// any other junk) cannot blank an icon: such a file is skipped and the built-in icon stays.
fn looks_like_image(path: &Path, is_svg: bool) -> bool {
    let mut head = [0u8; 512];
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    let head = &head[..read];
    if is_svg {
        // Allow a BOM, an XML declaration, comments or a doctype before the root element.
        String::from_utf8_lossy(head).contains("<svg")
    } else {
        head.starts_with(PNG_SIGNATURE)
    }
}

/// Collect the usable `<stem>.svg|png` files of one directory as `stem -> path`. `.svg` wins
/// over `.png` within the directory. `.png.inactive` shells and other extensions are ignored.
fn scan_stems(dir: &Path) -> HashMap<String, PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return HashMap::new();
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
        if !looks_like_image(&path, is_svg) {
            tracing::debug!(file = %path.display(), "ignoring an icon file that is not a valid image");
            continue;
        }
        match local.get(stem) {
            Some((existing_is_svg, _)) if *existing_is_svg || !is_svg => {}
            _ => {
                local.insert(stem.to_owned(), (is_svg, path));
            }
        }
    }
    local.into_iter().map(|(k, (_, path))| (k, path)).collect()
}

/// Folds one directory's files (keyed by theme name) into `found`; entries already present
/// (from a higher-priority directory) win.
fn scan_directory(dir: &Path, found: &mut HashMap<String, PathBuf>) {
    for (name, path) in scan_stems(dir) {
        found.entry(name).or_insert(path);
    }
}

/// The user's config-folder replacements, keyed by theme name so they take the same route
/// as every other override. Registered under the icon's *exact* name, which beats a plain
/// bundled file of the same icon (see [`lookup`]).
fn scan_config_icons(dir: &Path) -> HashMap<String, PathBuf> {
    let mut stems = scan_stems(dir);
    Icon::ALL
        .iter()
        .filter_map(|icon| Some((icon.name().to_owned(), stems.remove(icon.stem())?)))
        .collect()
}

/// What shells contained before they held artwork: a text note, or nothing at all. A shell
/// that still has exactly this content (or is empty) was never touched by the user, so it is
/// safe to fill it with the icon.
const LEGACY_PLACEHOLDER_TEXT: &[u8] =
    b"Placeholder. Save <IconName>.svg next to this file (colours are kept), or put a real PNG\n\
      here and rename it to <IconName>.png. Then restart the app.\n";

const ICONS_README: &str = "\
Custom icons for Gmail Native
=============================

Every icon in the app has a placeholder in this folder, for example:

    Inbox.png.inactive
    StarOn.png.inactive

Each placeholder contains the icon's current artwork as SVG text. To change an icon, rename
the placeholder and edit it:

    Inbox.png.inactive  ->  Inbox.svg     (any colours)

or save your own artwork next to it:

    Inbox.svg        (any colours; no renaming needed)
    Inbox.png        (a real PNG)

Then restart the app. Placeholders are only created for icons that have no .svg/.png yet, and
your own files are never overwritten or deleted (a placeholder that is still empty, from an
older version, is filled in). Delete an .svg/.png to go back to the built-in icon. Files that
are not valid images are ignored.
";

/// The built-in SVG artwork of `icon`: first from the icon directories on disk (`data/icons`,
/// `/usr/share/gmail-native/icons`, ...), then from the pack compiled into the binary, so the
/// answer does not depend on where the program was built or installed. `None` for the few
/// icons that have no bundled artwork (they use the system theme).
fn builtin_svg(icon: Icon) -> Option<String> {
    let name = icon.name();
    let plain = name.strip_suffix("-symbolic").unwrap_or(name);
    let on_disk = icon_directories().iter().find_map(|dir| {
        [name, plain].iter().find_map(|stem| {
            let path = dir.join(format!("{stem}.svg"));
            let meta = fs::metadata(&path).ok()?;
            if !meta.is_file() || meta.len() > MAX_OVERRIDE_BYTES {
                return None;
            }
            fs::read_to_string(path)
                .ok()
                .filter(|text| text.contains("<svg"))
        })
    });
    on_disk.or_else(|| {
        [name, plain]
            .iter()
            .find_map(|stem| bundled_icons::svg(stem))
            .map(str::to_owned)
    })
}

/// An editable starting point for an icon that has no artwork anywhere (not bundled, not in
/// the theme): a valid SVG, so renaming the shell to `<IconName>.svg` works.
fn template_svg(icon: Icon) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- {stem}: replace this square with your artwork, rename this file to {stem}.svg and\n\
              restart the app. The app currently shows the system theme icon \"{name}\". -->\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" viewBox=\"0 0 16 16\">\n\
         \x20 <rect x=\"2\" y=\"2\" width=\"12\" height=\"12\" rx=\"2\" fill=\"none\" stroke=\"#5f6368\" stroke-width=\"1.5\"/>\n\
         </svg>\n",
        stem = icon.stem(),
        name = icon.name(),
    )
}

/// The glyph the system icon theme (Adwaita) draws for `icon`, as SVG text. Needs an
/// initialised GTK, so it is only called from [`install_icon_directory`].
fn theme_svg(icon: Icon) -> Option<String> {
    let display = gdk::Display::default()?;
    let theme = gtk::IconTheme::for_display(&display);
    std::iter::once(icon.name())
        .chain(icon.fallback())
        .filter(|candidate| theme.has_icon(candidate))
        .find_map(|candidate| {
            let paintable = theme.lookup_icon(
                candidate,
                &[],
                64,
                1,
                gtk::TextDirection::None,
                gtk::IconLookupFlags::empty(),
            );
            let (bytes, _) = paintable
                .file()?
                .load_contents(gio::Cancellable::NONE)
                .ok()?;
            let text = String::from_utf8(bytes.to_vec()).ok()?;
            (text.len() as u64 <= MAX_OVERRIDE_BYTES && text.contains("<svg")).then_some(text)
        })
}

/// True for a shell that holds nothing the user wrote: empty, or the old text note.
fn is_untouched_shell(path: &Path) -> bool {
    fs::read(path).is_ok_and(|content| content.is_empty() || content == LEGACY_PLACEHOLDER_TEXT)
}

/// Create a missing `<IconName>.png.inactive` shell for every icon that has neither an `.svg`
/// nor a `.png` in `directory`. Existing shells and real files are never touched, so start-up
/// does not rewrite the user's configuration, with one exception: a shell that is still empty
/// (or holds the old text note) from an earlier version is filled in. A shell holds the icon's
/// built-in SVG (rename it to `<IconName>.svg` to edit it), else a small template. Returns
/// how many shells were created or filled in. [`install_icon_directory`] additionally uses the
/// system theme's glyph for icons that have no bundled artwork.
#[cfg(test)]
fn initialize_icon_placeholders(directory: &Path) -> io::Result<usize> {
    initialize_icon_placeholders_with(directory, |_| None)
}

fn initialize_icon_placeholders_with(
    directory: &Path,
    theme: impl Fn(Icon) -> Option<String>,
) -> io::Result<usize> {
    fs::create_dir_all(directory)?;
    let readme = directory.join("README.txt");
    if !readme.exists() {
        // Best effort: the README is a courtesy, the shells are the feature.
        let _ = fs::write(&readme, ICONS_README);
    }
    let mut created = 0;
    for icon in Icon::ALL {
        let stem = icon.stem();
        if directory.join(format!("{stem}.png")).exists()
            || directory.join(format!("{stem}.svg")).exists()
        {
            continue;
        }
        let inactive = directory.join(format!("{stem}.png.inactive"));
        let exists = inactive.exists();
        if exists && !is_untouched_shell(&inactive) {
            continue; // already has artwork or the user's own notes: leave it alone
        }
        let content = builtin_svg(*icon)
            .or_else(|| theme(*icon))
            .unwrap_or_else(|| template_svg(*icon));
        if exists {
            // An empty shell from an earlier version: nothing of the user's is lost.
            if fs::write(&inactive, content).is_ok() {
                created += 1;
            }
            continue;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&inactive)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(content.as_bytes()) {
                    let _ = fs::remove_file(&inactive);
                    return Err(error);
                }
                created += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(created)
}

/// Create the config-folder placeholders, scan every icon directory once and register them
/// with GTK's icon theme (which also makes a `hicolor/` layout inside them work). Call after
/// GTK is initialised and before the first window is built; later calls are ignored.
pub fn install_icon_directory() {
    let config_dir = crate::config::Config::icons_dir();
    // Unpack the compiled-in pack first: the placeholders and the search paths below use it.
    let _ = BUNDLED_DIR.set(unpack_bundled_pack(&glib::user_cache_dir()));
    match initialize_icon_placeholders_with(&config_dir, theme_svg) {
        Ok(0) => {}
        Ok(created) => {
            tracing::info!(created, dir = %config_dir.display(), "icon placeholders created")
        }
        Err(error) => {
            tracing::warn!(%error, dir = %config_dir.display(), "could not prepare the icon folder")
        }
    }

    let dirs: Vec<PathBuf> = icon_directories()
        .into_iter()
        .filter(|dir| dir.is_dir())
        .collect();

    // The config folder is first, so a user's file beats anything bundled or packaged.
    let mut overrides = scan_config_icons(&config_dir);
    let from_config = overrides.len();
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

    tracing::info!(
        directories = dirs.len(),
        overrides = overrides.len(),
        from_config,
        "icon directories registered"
    );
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

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gmail-native-icons-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stems_are_unique_file_safe_and_named_after_the_variant() {
        let mut seen = HashSet::new();
        for icon in Icon::ALL {
            let stem = icon.stem();
            assert!(!stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphanumeric()));
            assert!(seen.insert(stem), "duplicate stem {stem}");
        }
        assert_eq!(Icon::StarOn.stem(), "StarOn");
        assert_eq!(Icon::Compose.stem(), "Compose");
    }

    #[test]
    fn placeholders_are_created_once_and_never_overwrite_user_files() {
        let dir = scratch_dir("placeholders");
        let created = initialize_icon_placeholders(&dir).unwrap();
        assert_eq!(created, Icon::ALL.len());
        assert!(dir.join("Inbox.png.inactive").is_file());
        assert!(dir.join("README.txt").is_file());

        // A second start creates nothing.
        assert_eq!(initialize_icon_placeholders(&dir).unwrap(), 0);

        // The user edits one shell and supplies an SVG for another icon.
        fs::write(dir.join("Inbox.png.inactive"), b"my notes").unwrap();
        fs::write(
            dir.join("Compose.svg"),
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        )
        .unwrap();
        fs::remove_file(dir.join("Compose.png.inactive")).unwrap();
        assert_eq!(initialize_icon_placeholders(&dir).unwrap(), 0);
        assert_eq!(
            fs::read(dir.join("Inbox.png.inactive")).unwrap(),
            b"my notes"
        );
        // No shell comes back for an icon that now has a real file.
        assert!(!dir.join("Compose.png.inactive").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shells_contain_the_icon_artwork_not_nothing() {
        let dir = scratch_dir("artwork");
        initialize_icon_placeholders(&dir).unwrap();
        for icon in Icon::ALL {
            let text =
                fs::read_to_string(dir.join(format!("{}.png.inactive", icon.stem()))).unwrap();
            assert!(text.contains("<svg"), "{:?} shell is not an SVG", icon);
        }
        // The icon from the report: it must hold the bundled glyph, not nothing.
        let warning = fs::read_to_string(dir.join("Warning.png.inactive")).unwrap();
        assert!(warning.contains("<svg") && warning.len() > 100);
        // An icon without bundled artwork gets the editable template.
        let error = fs::read_to_string(dir.join("Error.png.inactive")).unwrap();
        assert!(error.contains("Error.svg"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_and_legacy_shells_are_filled_but_user_edits_are_kept() {
        let dir = scratch_dir("refill");
        fs::write(dir.join("Warning.png.inactive"), b"").unwrap();
        fs::write(dir.join("Inbox.png.inactive"), LEGACY_PLACEHOLDER_TEXT).unwrap();
        fs::write(dir.join("Compose.png.inactive"), b"my own notes").unwrap();
        let touched = initialize_icon_placeholders(&dir).unwrap();
        assert_eq!(touched, Icon::ALL.len() - 1);
        for name in ["Warning", "Inbox"] {
            let text = fs::read_to_string(dir.join(format!("{name}.png.inactive"))).unwrap();
            assert!(text.contains("<svg"), "{name} was not filled in");
        }
        assert_eq!(
            fs::read(dir.join("Compose.png.inactive")).unwrap(),
            b"my own notes"
        );
        assert_eq!(initialize_icon_placeholders(&dir).unwrap(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_embedded_pack_is_unpacked_for_gtk() {
        let base = scratch_dir("unpack");
        let dir = unpack_bundled_pack(&base).unwrap();
        assert!(dir.join("dialog-warning.svg").is_file());
        assert!(dir
            .join("hicolor/scalable/apps")
            .join(format!("{}.svg", bundled_icons::APP_ICON_NAME))
            .is_file());
        // Unpacking again leaves matching files alone and repairs a damaged one.
        fs::write(dir.join("alarm.svg"), b"broken").unwrap();
        unpack_bundled_pack(&base).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("alarm.svg")).ok().as_deref(),
            bundled_icons::svg("alarm")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn config_folder_files_override_by_icon_name_and_junk_is_ignored() {
        let dir = scratch_dir("override");
        initialize_icon_placeholders(&dir).unwrap();
        fs::write(dir.join("StarOn.svg"), b"<?xml version='1.0'?><svg/>").unwrap();
        // A placeholder renamed to .png without real artwork must not blank the icon.
        fs::copy(dir.join("Inbox.png.inactive"), dir.join("Inbox.png")).unwrap();
        // A real PNG signature is accepted.
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(&[0; 32]);
        fs::write(dir.join("Compose.png"), png).unwrap();

        let found = scan_config_icons(&dir);
        assert_eq!(
            found.get(Icon::StarOn.name()).map(PathBuf::as_path),
            Some(dir.join("StarOn.svg").as_path())
        );
        assert!(found.contains_key(Icon::Compose.name()));
        assert!(
            !found.contains_key(Icon::Inbox.name()),
            "junk .png was used"
        );

        // The exact icon name beats a bundled full-colour file of the same icon.
        let mut all = found;
        all.insert("starred".to_owned(), PathBuf::from("/bundled/starred.svg"));
        assert_eq!(
            lookup(&all, "starred-symbolic"),
            Some(dir.join("StarOn.svg").as_path())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_system_label_and_category_has_an_icon() {
        for label in SystemLabel::SIDEBAR {
            assert!(!Icon::for_system_label(label).name().is_empty());
        }
        for category in Category::DEFAULT_TABS {
            assert!(!Icon::for_category(category).name().is_empty());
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
