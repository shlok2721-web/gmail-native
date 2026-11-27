#!/usr/bin/env python3
"""Install the colour mail-icon pack into data/icons under the names the app asks for.

usage: tools/map-icon-pack.py <unpacked-pack-dir> [<data/icons dir>]

Each app icon (see src/ui/icons.rs) is copied from the pack to `<theme-name-without
"-symbolic">.svg`. The suffix is dropped on purpose: GTK recolours `*-symbolic.svg` files,
which would turn these stroke-drawn colour icons into solid blobs. The app's loader accepts
the plain name for the symbolic icon (see `icons::lookup`).
Icons the pack lacks keep falling back to the system theme.
"""
import re
import shutil
import sys
from pathlib import Path

# app icon theme name (without -symbolic)  ->  file in the pack (relative to svg/)
MAP = {
    "sidebar-show": "navigation/menu",
    "open-menu": "navigation/menu",
    "emblem-system": "account-settings/settings",
    "view-more": "navigation/more-vertical",
    "view-more-horizontal": "navigation/more-horizontal",
    "edit-find": "navigation/search",
    "edit-clear": "navigation/close",
    "window-close": "navigation/close",
    "list-add": "navigation/add",
    "object-select": "navigation/check",
    "view-refresh": "navigation/refresh",
    "go-previous": "navigation/chevron-left",
    "go-next": "navigation/chevron-right",
    "pan-down": "navigation/chevron-down",
    "pan-up": "navigation/chevron-up",
    "mail-unread": "mailboxes/inbox",
    "alarm": "mailboxes/snoozed",
    "mail-send": "mailboxes/sent",
    "document-edit": "mailboxes/drafts",
    "emblem-important": "mailboxes/important",
    "folder": "mailboxes/all-mail",
    "mail-mark-junk": "mailboxes/spam",
    "user-trash": "mailboxes/trash",
    "tag": "mailboxes/label",
    "mail-archive": "mailboxes/archive",
    "system-users": "account-settings/users",
    "emblem-favorite": "productivity/promotions",
    "dialog-information": "productivity/updates",
    "mail-replied": "productivity/forums",
    "mail-message-new": "message-actions/compose",
    "mail-reply-sender": "message-actions/reply",
    "mail-reply-all": "message-actions/reply-all",
    "mail-forward": "message-actions/forward",
    "mail-read": "message-actions/mail-read",
    "mail-mark-unread": "message-actions/mail-unread",
    "go-jump": "message-actions/move-to-folder",
    "document-print": "message-actions/print",
    "folder-download": "attachments/download",
    "edit-undo": "editor/undo",
    "edit-redo": "editor/redo",
    "mail-attachment": "attachments/attach",
    "text-x-generic": "attachments/file",
    "image-x-generic": "attachments/image",
    "audio-x-generic": "attachments/audio",
    "video-x-generic": "attachments/video",
    "package-x-generic": "attachments/file-zip",
    "x-office-document": "attachments/file-text",
    "x-office-spreadsheet": "attachments/file-sheet",
    "x-office-presentation": "attachments/file-slides",
    "x-office-calendar": "productivity/calendar",
    "avatar-default": "account-settings/user",
    "system-log-out": "account-settings/sign-out",
    "network-offline": "account-settings/offline",
    "help-about": "account-settings/info",
    "preferences-system-notifications": "account-settings/notifications",
    "dialog-warning": "account-settings/warning",
}

STAR = "mailboxes/starred"
GREY = "#9aa0a6"


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    pack = Path(sys.argv[1]) / "svg"
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(__file__).resolve().parent.parent / "data" / "icons"
    out.mkdir(parents=True, exist_ok=True)

    copied = 0
    for name, source in MAP.items():
        src = pack / f"{source}.svg"
        if not src.is_file():
            print(f"missing in pack: {source}")
            continue
        shutil.copyfile(src, out / f"{name}.svg")
        copied += 1

    # The pack has one outline star; derive the two states the list needs.
    star = (pack / f"{STAR}.svg").read_text()
    (out / "starred.svg").write_text(re.sub(r'fill="none"', 'fill="#fbbc04"', star, count=1))
    (out / "non-starred.svg").write_text(re.sub(r'stroke="#[0-9a-fA-F]+"', f'stroke="{GREY}"', star, count=1))
    copied += 2

    app_icon = Path(sys.argv[1]) / "app-icon.svg"
    if app_icon.is_file():
        target = out / "hicolor" / "scalable" / "apps"
        target.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(app_icon, target / "io.github.gmailnative.GmailNative.svg")
        copied += 1
    print(f"installed {copied} icons into {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
