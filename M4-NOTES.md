# M4 — Compose, reply, drafts, undo send

Code-only delivery: **not compiled here.** The 81 headless tests (models + Gmail layer) pass in a probe crate; the GTK/Relm4 UI (`src/ui/compose/*`, `src/ui/window.rs`, conversation view) was written by hand and needs a first build on your machine.

## What's in
- Compose / reply / reply-all / forward (inline quote, `Re:`/`Fwd:` never doubled, Reply-To else From, reply-all = To+Cc minus self, deduped).
- Drafts: autosave ~2 s (create once, then update), keep/discard on close, opening a thread in Drafts reopens it for editing.
- Attachments via file dialog (25 MB each, encoded total capped at 35 MB), list with remove.
- Undo send (setting: 0/5/10/20/30 s, default 10): save draft → wait → `drafts.send`.
- Signature from send-as settings (plain text); local recipient completion (no People API).
- Plain-text bodies in the conversation view (`format=raw` + mail-parser, html2text fallback).
- Send is never blindly retried; unknown outcome → check draft / Sent by Message-ID → "Not sent" / "Sent" / "Not sure" dialog (Close / Open Sent / Send Again…).
- Header-injection rejection, address validation, redacted `Debug` (no addresses/subjects/bodies in logs).

## Layout
`models/{draft,autosave,contacts,body}.rs`, `store.rs`, `gmail/{mime,drafts,send,bodies,upload,sendas}.rs`, `ui/compose/{mod,recipient,window}.rs`, wiring in `ui/window.rs`.

## Decisions (spec defaults)
Plain text only; separate compose windows; 10 s undo; forwarding is inline (attachments later); no People API scope.

## Deviations
- `rust-version` bumped to **1.98** (mail-parser 1.0.2).
- Contacts stored locally (0600) and deleted on sign-out.

## Unverified assumptions — check against real Gmail
1. Upload endpoint accepts up to 35 MB.
2. Gmail keeps a client-supplied Message-ID (needed for post-send confirmation).
3. Gmail strips Bcc from delivered copies.
4. Multipart draft upload metadata shape (`message.threadId`).
5. 25 MB raw attachment ≈ 34 MB encoded.

## Likely first-build friction
`gtk::FileDialog::open_multiple` callback, `adw::MessageDialog`, Popover parenting/unparent on destroy, `update_property` accessible labels.
