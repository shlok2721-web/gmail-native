# M7 notes: icon folder, black/red theme, infinite scroll

**Code-only delivery. Nothing in this revision was compiled, checked or run.** The M6 tree it
started from does compile (`cargo check` passed on it); the changes below have not been
through a compiler yet. Expect to fix a few small type or borrow errors on the first build.

## 1. Replaceable icons (`~/.config/gmail-native/icons/`)

On every start the app creates `<IconName>.png.inactive` for each icon that has neither
`<IconName>.svg` nor `<IconName>.png`:

    ~/.config/gmail-native/icons/Inbox.png.inactive
    ~/.config/gmail-native/icons/StarOn.png.inactive

* Save `Inbox.svg` next to it (any colours, no renaming) and restart: that icon is replaced.
* A real PNG works as `Inbox.png`. A placeholder renamed to `.png` without real artwork is
  ignored (the file must start with the PNG signature / contain `<svg`), so it cannot blank an icon.
* Existing files are never overwritten. Files beat the bundled colour pack in `data/icons`.
* Names are the Rust variant names (`Icon::stem`), listed by `ls ~/.config/gmail-native/icons`.
* Code: `ui/icons.rs` (`initialize_icon_placeholders`, `scan_config_icons`), `Config::icons_dir`.

## 2. Theme

* `data/styles/palette-dark.css` / `palette-light.css`: neutral greys (R=G=B, true black
  window `#0a0a0a`), accent = Gmail red instead of libadwaita blue. Swapped live on theme change.
* Brand colours from the icon pack are named colours: `gm_red`, `gm_yellow`, `gm_green`, `gm_blue`.
* Read mail is darker, unread brighter; category tabs use their icon colours; avatars are flat
  Gmail colours; new colour envelope app icon (no blue) used as the header logo.
* Blue only shows where your icon pack itself is blue (Sent, Drafts, All Mail, Social tab).

## 3. Infinite scroll

* No pages. When the viewport is within 1.5 screens of the end, the list asks for more; each
  request is **3 conversations** (`sync::BATCH_SIZE`), plus one `threads.list` only when the
  queue of known ids runs low. Requests continue while the person keeps scrolling and stop by
  themselves once enough is loaded ahead.
* **The current view always wins.** Every view change (mailbox, tab, search, refresh, sign-out)
  aborts the previous view's tasks (`window.rs::cancel_loading`). Aborting drops the futures, so
  in-flight HTTP requests are cancelled (`gather_bounded` uses a `JoinSet`, whose drop aborts
  its tasks). Opening a conversation pauses older-mail loading and scrolling resumes it.
  Late results are discarded by `view_id` / `generation`.
* Searches always go to Gmail over all mail and stream in batches of three, then continue by
  scrolling like any list. They never depend on what is loaded.
* Background refreshes merge into the list (`models::thread::merge_refreshed`) so the scroll
  position and the rows loaded by scrolling survive.
* A failed batch pauses further attempts for 5 s and shows a toast.
* `]` loads older conversations now; `[` jumps to the top.

## 4. Poll interval setting

* Settings → General → **New mail → Check for new mail every** (15 s, 30 s, 1, 2, 5, 10, 30 min, 1 h).
* Stored as `[sync] poll_interval_seconds` in `config.toml` (default 60, clamped to 15 s – 1 h).
* Read when the poller starts, so a change applies after restarting the app.
