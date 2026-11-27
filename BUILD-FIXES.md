# Build failure fixes

This archive addresses the supplied `cargo clippy --all-targets -- -D warnings` report.

## Changes

1. `src/gmail/models.rs`
   - `HistoryRef` is now an empty deserialization struct. The polling path only checks whether the history array is empty, so Gmail's unused `id` field is ignored rather than allocated as a `String`.
   - Removed the unused `SentResource` response model; the send request consumes the response with `serde::de::IgnoredAny` instead.
2. `src/gmail/send.rs`
   - `SendResult::Sent` is a unit variant because the current UI only needs the success state.
   - The Gmail send response is parsed as `IgnoredAny`, avoiding allocation of message and thread IDs that the UI currently discards.
   - `SendResult` derives only `Debug`; it contains `AppError`, which is not `Clone`, `PartialEq`, or `Eq`.
   - The ambiguous-send error is now used for a warning log. The existing no-blind-retry / confirmation flow is unchanged.
3. `src/ui/compose/window.rs` and `src/ui/window.rs`
   - Boxed `SendJob` in `ComposeOutput::ReadyToSend` to reduce the size of the enum carried through the UI event path.
   - Updated the producer and consumer for the boxed value.
   - Removed unused stored references to the banner and From dropdown. The widgets remain parent-owned, displayed, and connected to their signal handlers.
4. `src/ui/icons.rs`
   - Removed the module-wide `dead_code` suppression.
   - Scoped allowances to the intentional icon catalogue entries and currently unwired Gmail label / attachment mapping helpers.
   - Removed unused legacy string constants and wrapper functions; tests now exercise the typed icon methods directly.
5. `src/gmail/mime.rs`
   - Rewrote the two test `Draft::default()` assignments as struct-update initializers to satisfy `clippy::field_reassign_with_default` without changing test data.
6. `README.md`
   - Aligned the documented minimum Rust version with the manifest's `rust-version = "1.98"`.

## Scope

No dependencies were added. The project remains a native GTK4/libadwaita Gmail client using Google's Gmail REST API and OAuth endpoints. No Outlook, Exchange, IMAP, SMTP, or embedded web view functionality was added.

## Validation

The editing environment does not have `cargo`, `rustc`, or `rustfmt` installed. Therefore this archive has not been compiled or tested here. Run these commands in the project's Rust/GTK build environment:

```sh
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```
