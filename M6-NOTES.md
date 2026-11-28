# M5 close-out and M6 progress

Code-only delivery: **nothing here has been compiled.** Build once everything is written.

## Done in this round
- **Keyring-backed OAuth client** (`gmail/credential_store.rs`, `ui/signin.rs`, wiring in `ui/window.rs`).
  First run shows a setup form instead of asking for a config file. Client ID + secret go to the
  Secret Service; legacy `[oauth]` in `config.toml` is migrated and scrubbed; env vars still win.
  `OAuthClient` and `OAuthSettings` have redacted `Debug`. Keyring failures get a readable message.
- **Attachment download** (`gmail/attachments.rs`): a Save button per attachment, GTK save dialog,
  decoded from the raw message (no separate `attachments.get` path), 0600 file, 60 MB in-memory cap.
- **Quota pacing** (`gmail/quota.rs`): token bucket charged per request by Google's method table.
  Sized for the stricter, newest numbers (see below). Override: `GMAIL_NATIVE_QUOTA_PER_MINUTE`.
- **M5 CSS**: keyboard cursor row, key caps, wake-time pill, label-entry error state,
  reading-pane layout (`gm-pane-below`), attachment rows, setup error box.
- Docs and desktop/packaging files updated.

## API quota: what Google's docs say (checked Nov 2026)
Google's pages disagree by version:
- older: `threads.get` = 10 units, per-user limit 250 units/second;
- newest: `threads.get` = 40 units (120 for `format=full`), per-user limit 6,000 units/minute,
  and exceeding quota is "planned to incur charges … later in 2026".

A 50-row page is 50 × 40 = 2,000 units, a third of the per-minute budget, so the limiter assumes
the newest numbers. If the account is on the old 250/s regime the limiter only costs a few seconds
on back-to-back pages; raise `GMAIL_NATIVE_QUOTA_PER_MINUTE` then. Lowering `PAGE_SIZE` (50) is the
other lever. Verify in the Cloud Console quota page of your project.

## First-build friction to expect
- `adw::PasswordEntryRow` / `connect_entry_activated` (libadwaita 1.2+, `gnome_45` feature covers it).
- `gtk::FileDialog::save` + `initial_name` (GTK 4.10+).
- `keyring::Error::{NoStorageAccess, PlatformFailure}` variants (keyring 3.x).
- Slice patterns and `Method` constants in `quota_cost`.
- `Resolved` is carried inside `WindowInput` (needs `Debug`; it derives it, `OAuthClient` is redacted).

## Still open (needs design + a real build before it is worth writing)
- Incremental history sync with a persisted history ID and 404 → full resync.
- SQLite cache (migrations, FTS5), offline queue.
- HTML email renderer (safe tree, remote-image consent, `cid:` images) — the largest remaining piece.
- Screen-reader pass (Orca), high-contrast check, visible focus ring.
- Dividers position not remembered; filters / vacation / signature editing (extra scopes);
  label colours and nested labels; send-later; notification action buttons.
- Google verification for `gmail.modify` (restricted scope), privacy policy, bundled client decision.
