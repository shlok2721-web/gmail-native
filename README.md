# Gmail Native

A Gmail-only desktop client written in Rust with GTK4 / libadwaita (via Relm4). No web view.

## Status
| Milestone | State |
|---|---|
| M1 Native shell (sidebar, header, virtualised list, themes, density) | done |
| M2 Google sign-in (PKCE), keyring, labels, threads, conversation metadata | done |
| M3 Archive / trash / star / read with Undo, pagination, change polling | done |
| M4 Compose, reply, send, drafts | next |

## Build prerequisites (Linux)
GTK 4.12+, libadwaita 1.4+, `libdbus-1-dev` (keyring), a Rust toolchain >= 1.98 (see `rust-version` in `Cargo.toml`).

## Configure Google access
1. Google Cloud Console -> enable the **Gmail API**.
2. Create an OAuth client of type **Desktop app**. While the consent screen is in
   "Testing", add your account as a test user.
3. Put the credentials in `~/.config/gmail-native/config.toml`:
   ```toml
   [oauth]
   client_id = "…apps.googleusercontent.com"
   client_secret = "…"
   ```
   or export `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET`.

The refresh token is stored only in the Secret Service (GNOME Keyring / KWallet).

## Icons
Icons are loaded at run time from a directory of SVGs (`<icon-name>.svg`), searched in:
`$GMAIL_NATIVE_ICON_DIR`, `~/.local/share/gmail-native/icons`, `data/icons`,
`/usr/share/gmail-native/icons`. Names are listed in `src/ui/icons.rs`; anything missing
falls back to the Adwaita theme.

## Layout
```
src/models/   GTK-free domain types (labels, threads, messages, actions)   + unit tests
src/gmail/    OAuth, keyring, HTTP client (retry/backoff), labels, threads, actions
src/session.rs  sign-in / restore / sign-out orchestration
src/ui/       Relm4 components: window, header, sidebar, inbox, conversation, sign-in
```

## Tests
`cargo test` runs the GTK-free unit tests (address parsing, date formatting, query
building, thread summarising, action semantics, PKCE and callback parsing, icon table).
