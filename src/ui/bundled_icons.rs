//! The icon pack of `data/icons`, compiled into the binary.
//!
//! Icons used to be looked up only in directories that exist on the machine that *built*
//! the program (`CARGO_MANIFEST_DIR`) or in `/usr/share`. A binary that was built elsewhere
//! (CI artefact, copied between machines, `cargo install`) therefore showed none of the
//! bundled artwork, not even the application logo next to the account avatar. Embedding the
//! pack (about 16 KB) makes every build self-contained. `ui::icons` unpacks it to the user's
//! cache directory so GTK's icon theme and the override scan can read it as ordinary files.
//!
//! Regenerate the list with `tools/gen-bundled-icons.py` after adding or removing an SVG;
//! the `bundled_pack_matches_the_data_directory` test fails when the two drift apart.

/// `(file stem, SVG text)` of every `data/icons/*.svg`, sorted by stem.
pub const ICONS: &[(&str, &str)] = &[
    ("alarm", include_str!("../../data/icons/alarm.svg")),
    (
        "audio-x-generic",
        include_str!("../../data/icons/audio-x-generic.svg"),
    ),
    (
        "avatar-default",
        include_str!("../../data/icons/avatar-default.svg"),
    ),
    (
        "dialog-information",
        include_str!("../../data/icons/dialog-information.svg"),
    ),
    (
        "dialog-warning",
        include_str!("../../data/icons/dialog-warning.svg"),
    ),
    (
        "document-edit",
        include_str!("../../data/icons/document-edit.svg"),
    ),
    (
        "document-print",
        include_str!("../../data/icons/document-print.svg"),
    ),
    (
        "edit-clear",
        include_str!("../../data/icons/edit-clear.svg"),
    ),
    ("edit-find", include_str!("../../data/icons/edit-find.svg")),
    ("edit-redo", include_str!("../../data/icons/edit-redo.svg")),
    ("edit-undo", include_str!("../../data/icons/edit-undo.svg")),
    (
        "emblem-favorite",
        include_str!("../../data/icons/emblem-favorite.svg"),
    ),
    (
        "emblem-important",
        include_str!("../../data/icons/emblem-important.svg"),
    ),
    (
        "emblem-system",
        include_str!("../../data/icons/emblem-system.svg"),
    ),
    ("folder", include_str!("../../data/icons/folder.svg")),
    (
        "folder-download",
        include_str!("../../data/icons/folder-download.svg"),
    ),
    ("go-jump", include_str!("../../data/icons/go-jump.svg")),
    ("go-next", include_str!("../../data/icons/go-next.svg")),
    (
        "go-previous",
        include_str!("../../data/icons/go-previous.svg"),
    ),
    (
        "help-about",
        include_str!("../../data/icons/help-about.svg"),
    ),
    (
        "image-x-generic",
        include_str!("../../data/icons/image-x-generic.svg"),
    ),
    ("list-add", include_str!("../../data/icons/list-add.svg")),
    (
        "mail-archive",
        include_str!("../../data/icons/mail-archive.svg"),
    ),
    (
        "mail-attachment",
        include_str!("../../data/icons/mail-attachment.svg"),
    ),
    (
        "mail-forward",
        include_str!("../../data/icons/mail-forward.svg"),
    ),
    (
        "mail-mark-junk",
        include_str!("../../data/icons/mail-mark-junk.svg"),
    ),
    (
        "mail-mark-unread",
        include_str!("../../data/icons/mail-mark-unread.svg"),
    ),
    (
        "mail-message-new",
        include_str!("../../data/icons/mail-message-new.svg"),
    ),
    ("mail-read", include_str!("../../data/icons/mail-read.svg")),
    (
        "mail-replied",
        include_str!("../../data/icons/mail-replied.svg"),
    ),
    (
        "mail-reply-all",
        include_str!("../../data/icons/mail-reply-all.svg"),
    ),
    (
        "mail-reply-sender",
        include_str!("../../data/icons/mail-reply-sender.svg"),
    ),
    ("mail-send", include_str!("../../data/icons/mail-send.svg")),
    (
        "mail-unread",
        include_str!("../../data/icons/mail-unread.svg"),
    ),
    (
        "network-offline",
        include_str!("../../data/icons/network-offline.svg"),
    ),
    (
        "non-starred",
        include_str!("../../data/icons/non-starred.svg"),
    ),
    (
        "object-select",
        include_str!("../../data/icons/object-select.svg"),
    ),
    ("open-menu", include_str!("../../data/icons/open-menu.svg")),
    (
        "package-x-generic",
        include_str!("../../data/icons/package-x-generic.svg"),
    ),
    ("pan-down", include_str!("../../data/icons/pan-down.svg")),
    ("pan-up", include_str!("../../data/icons/pan-up.svg")),
    (
        "preferences-system-notifications",
        include_str!("../../data/icons/preferences-system-notifications.svg"),
    ),
    (
        "sidebar-show",
        include_str!("../../data/icons/sidebar-show.svg"),
    ),
    ("starred", include_str!("../../data/icons/starred.svg")),
    (
        "system-log-out",
        include_str!("../../data/icons/system-log-out.svg"),
    ),
    (
        "system-users",
        include_str!("../../data/icons/system-users.svg"),
    ),
    ("tag", include_str!("../../data/icons/tag.svg")),
    (
        "text-x-generic",
        include_str!("../../data/icons/text-x-generic.svg"),
    ),
    (
        "user-trash",
        include_str!("../../data/icons/user-trash.svg"),
    ),
    (
        "video-x-generic",
        include_str!("../../data/icons/video-x-generic.svg"),
    ),
    ("view-more", include_str!("../../data/icons/view-more.svg")),
    (
        "view-more-horizontal",
        include_str!("../../data/icons/view-more-horizontal.svg"),
    ),
    (
        "view-refresh",
        include_str!("../../data/icons/view-refresh.svg"),
    ),
    (
        "window-close",
        include_str!("../../data/icons/window-close.svg"),
    ),
    (
        "x-office-calendar",
        include_str!("../../data/icons/x-office-calendar.svg"),
    ),
    (
        "x-office-document",
        include_str!("../../data/icons/x-office-document.svg"),
    ),
    (
        "x-office-presentation",
        include_str!("../../data/icons/x-office-presentation.svg"),
    ),
    (
        "x-office-spreadsheet",
        include_str!("../../data/icons/x-office-spreadsheet.svg"),
    ),
];

/// Name of the application icon (the envelope next to the account avatar).
pub const APP_ICON_NAME: &str = "io.github.gmailnative.GmailNative";

/// `data/icons/hicolor/scalable/apps/<APP_ICON_NAME>.svg`.
pub const APP_ICON: &str =
    include_str!("../../data/icons/hicolor/scalable/apps/io.github.gmailnative.GmailNative.svg");

/// The embedded artwork called `stem` (`starred`, not `starred-symbolic`).
pub fn svg(stem: &str) -> Option<&'static str> {
    ICONS
        .binary_search_by(|(name, _)| (*name).cmp(stem))
        .ok()
        .map(|index| ICONS[index].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_pack_matches_the_data_directory() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/icons");
        let mut on_disk: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "svg") {
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                    on_disk.push(stem.to_owned());
                }
            }
        }
        on_disk.sort();
        let embedded: Vec<&str> = ICONS.iter().map(|(name, _)| *name).collect();
        assert_eq!(on_disk, embedded, "run tools/gen-bundled-icons.py");
        assert!(
            embedded.windows(2).all(|pair| pair[0] < pair[1]),
            "must stay sorted"
        );
        for (name, text) in ICONS {
            assert!(text.contains("<svg"), "{name} is not an SVG");
        }
        assert!(APP_ICON.contains("<svg"));
    }

    #[test]
    fn lookup_by_stem() {
        assert!(svg("starred").is_some());
        assert!(svg("starred-symbolic").is_none());
        assert!(svg("does-not-exist").is_none());
    }
}
