# Gmail Native

A Gmail-only desktop client written in Rust with GTK4 / libadwaita (via Relm4). No web view, Outlook support, or general-purpose mail accounts.

## Status
| Milestone | State |
|---|---|
| M1 Native shell (sidebar, header, virtualised list, themes, density) | done |
| M2 Google sign-in (PKCE), keyring, labels, threads, conversation metadata | done |
| M3 Archive / trash / star / read with Undo, pagination, change polling | done |
| M4 Compose, reply, send, drafts | done |
| M5 Labels, snooze, shortcuts, notifications, settings, reading pane | done |
| M6 Reliability and release | implementation integrated; build/runtime verification pending (see M6-NOTES.md) |

## Build prerequisites (Linux)
GTK 4.12+, libadwaita 1.4+, `libdbus-1-dev` (keyring), and a Rust toolchain >= 1.98 (see `rust-version` in `Cargo.toml`). Building the SQLCipher/vendored-OpenSSL dependency also needs `perl`, `make`, and a C compiler. The Arch package declares these as build-time dependencies.

## Configure Google access
1. Google Cloud Console -> enable the **Gmail API**.
2. Create an OAuth client of type **Desktop app**. While the consent screen is in
   "Testing", add your account as a test user (tokens then expire after 7 days).
3. Start the app. On first run it shows a setup form: paste the **client ID** and
   **client secret**. They are stored in the system keyring (GNOME Keyring / KWallet via
   the Secret Service), never in a file.

Lookup order for the OAuth client: `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET`
environment variables (never stored), then the keyring, then a legacy `[oauth]` section in
`~/.config/gmail-native/config.toml`. A legacy section is moved into the keyring on first
start and removed from the file. "Use a different OAuth client…" on the sign-in page
replaces the stored client.

The refresh token and per-account random SQLCipher database key are stored only in the
Secret Service. Encrypted cache files live below
`~/.local/share/gmail-native/cache/` (the exact data directory follows the XDG user-data
location). Signing out removes the cache key before deleting the database file. If the
keyring is locked the desktop asks for its password; if no Secret Service is running,
sign-in cannot save a session and the app says so instead of falling back to plain files.

## Mail cache and offline behaviour
Each mailbox/category view keeps the newest configured number of conversations locally
(default choices: 10, 20, 30, 50, 100 or 200). Cached mail is shown before network refresh.
Older mail remains reachable through Gmail search; the cache-backed initial view does not
provide additional cached pages. With a size limit set, old message bodies are evicted first, down to a margin predicted from the recent write rate. Cache errors are best-effort and should not prevent live
Gmail access.

## HTML mail and images
Received HTML is sanitized and rendered with native GTK/Pango widgets. This is a bounded
email-oriented subset, not a browser: scripts, forms, stylesheets, selectors and general
layout CSS are not supported. Remote images are blocked until explicitly allowed for that
message. Inline `cid:` images are supported, but image bytes are not stored in the local
cache and are refetched when needed.

## Compose Markdown
The compose toolbar includes a **Markdown** toggle. When enabled, the message is sent as
plain text plus a sanitized HTML alternative, so recipients without HTML support still
receive the original Markdown text.

## Pasting formatted content
Copying a page from a browser (or pasting an HTML file's source) into compose sends it as a
formatted message with a plain-text alternative; **Remove formatting** goes back to plain text.
See `M8-NOTES.md`.

## Icons
Icons are loaded at run time from a directory of SVGs (`<icon-name>.svg`), searched in:
`$GMAIL_NATIVE_ICON_DIR`, `~/.local/share/gmail-native/icons`, `data/icons`,
`/usr/share/gmail-native/icons`. Names are listed in `src/ui/icons.rs`; anything missing
falls back to the Adwaita theme.

## Layout
```
src/models/   GTK-free domain types (labels, threads, messages, actions) + unit tests
src/gmail/    OAuth, keyring, Gmail API client, MIME, quota pacing, attachments
src/db/       SQLCipher schema, key management, cache queries and FTS5 search
src/mail/     MIME body parsing, HTML sanitization, bounded DOM and GTK renderer
src/sync.rs   Cache-first loading and per-view incremental history sync
src/session.rs  sign-in / restore / sign-out orchestration
src/ui/       Relm4 components: window, header, sidebar, inbox, conversation, compose
```

## Tests
`cargo test` runs the Rust unit-test suite. It includes GTK-free domain, MIME, cache and
sync tests, plus sanitizer and CSS-parser tests. GTK renderer behaviour and real Gmail
integration still require manual verification; see `M6-NOTES.md` for the validation order
and unverified edges.
