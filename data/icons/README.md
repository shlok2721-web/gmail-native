# Icons

Full-colour icon pack, mapped to the names the app asks for (`src/ui/icons.rs`).
Regenerate after updating the pack: `tools/map-icon-pack.py <unpacked-pack> data/icons`.

* Files are saved **without** the `-symbolic` suffix on purpose: GTK recolours
  `*-symbolic.svg` files with the theme foreground, which ruins colour icons. The loader
  accepts `starred.svg` for the `starred-symbolic` icon.
* To use a theme-coloured (symbolic) icon instead, add `<name>-symbolic.svg` (drawn with
  fills, not strokes) here or in `~/.local/share/gmail-native/icons`; the exact name wins.
* `hicolor/scalable/apps/` holds the application icon.
* Icons without a file here (Error, Save, Copy, checkboxes, NotSpam, FileCode) use the
  system icon theme.

## How the pack reaches the program

* The SVGs here are **compiled into the binary** (`src/ui/bundled_icons.rs`), so a binary
  built on another machine still shows them. At start-up they are unpacked to
  `$XDG_CACHE_HOME/gmail-native/bundled-icons` for GTK; any directory listed in
  `src/ui/icons.rs` (next to the executable, `/usr/share/...`, `$GMAIL_NATIVE_ICON_DIR`, ...)
  takes priority over that copy.
* After adding or removing an SVG here run `tools/gen-bundled-icons.py`
  (the `bundled_pack_matches_the_data_directory` test fails otherwise).
* The `<IconName>.png.inactive` files in `~/.config/gmail-native/icons` contain the icon's
  artwork as SVG text: rename one to `<IconName>.svg` to edit that icon.
