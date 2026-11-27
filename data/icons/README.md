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
