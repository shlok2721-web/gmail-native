# Gmail Native

A Gmail-only desktop client written in Rust with GTK4 / libadwaita (via Relm4). No web view.

## Status
| Milestone | State |
|---|---|
| M1 Native shell (sidebar, header, virtualised list, themes, density) | done |
| M2 Google sign-in (PKCE), keyring, labels, threads, conversation metadata | done |
| M3 Archive / trash / star / read with Undo, pagination, change polling | done |
| M4 Compose, reply, send, drafts | done |
| M5 Labels, snooze, shortcuts, notifications, settings, reading pane | done |
| M6 Reliability and release | in progress (see M6-NOTES.md) |

## Build prerequisites (Linux)
GTK 4.12+, libadwaita 1.4+, `libdbus-1-dev` (keyring), a Rust toolchain >= 1.98 (see `rust-version` in `Cargo.toml`).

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

The refresh token is stored only in the Secret Service as well. If the keyring is locked
the desktop asks for its password; if no Secret Service is running, sign-in cannot save a
session and the app says so instead of falling back to plain files.

## Icons
Icons are loaded at run time from a directory of SVGs (`<icon-name>.svg`), searched in:
`$GMAIL_NATIVE_ICON_DIR`, `~/.local/share/gmail-native/icons`, `data/icons`,
`/usr/share/gmail-native/icons`. Names are listed in `src/ui/icons.rs`; anything missing
falls back to the Adwaita theme.

## Layout
```
src/models/   GTK-free domain types (labels, threads, messages, actions)   + unit tests
src/gmail/    OAuth, keyring (tokens + OAuth client), HTTP client (retry/backoff, quota pacing), labels, threads, actions, attachments
src/session.rs  sign-in / restore / sign-out orchestration
src/ui/       Relm4 components: window, header, sidebar, inbox, conversation, sign-in
```

## Tests
`cargo test` runs the GTK-free unit tests (address parsing, date formatting, query
building, thread summarising, action semantics, PKCE and callback parsing, icon table).
