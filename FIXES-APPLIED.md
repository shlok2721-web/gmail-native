# Gmail Native – fixes applied

This source snapshot includes the following targeted fixes:

- Resolved the strict Clippy dead-code error by compiling the icon-placeholder test wrapper only in test builds; updated the stale module-doc reference.
- Made thread-summary batches fail closed on any non-404 fetch failure, empty thread response, or panicked worker instead of returning partial inbox rows.
- Selected the latest message by `internalDate`, rather than relying on message-array order, for inbox snippet and sort time.
- Prevented overlapping periodic history syncs from aborting one another.
- Kept per-view Gmail history cursors unchanged when the local cache replacement fails, allowing the next sync to replay the changes.
- Improved Gmail retry/error handling for structured rate-limit reasons, HTTP 408, transient idempotent transport/body failures, Retry-After, and Google-recommended exponential backoff. Ambiguous send outcomes remain non-retriable; explicit Google 403 quota refusals may be retried.
- Updated Gmail quota accounting for message/draft fetch formats (including the API's full-format default), thread fetches, attachments, and list/create/update/delete/trash/modify/send endpoints against Google's current published quota table.
- Added bounded HTML email table colspan/rowspan rendering and collision avoidance for cells covered by earlier rowspans.
- Set the default polling interval for new/default configurations to 15 seconds. Explicit saved user settings remain unchanged.

## Verification status

Source-level review and whitespace checks were completed. The uploaded build error was traced to `initialize_icon_placeholders`; the wrapper is now test-only.

This environment does not contain `cargo`, `rustc`, or `rustfmt`, and does not contain the GTK4 development package. Therefore `cargo fmt`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo check`, and `cargo test` could not be executed here. The project must still be built and tested in its Rust + GTK development environment before treating this snapshot as release-verified.

## M8

See `M8-NOTES.md`: predicted-headroom cache size cap, formatted-HTML paste/send, and privacy hardening (profile DB and config permissions, link scheme check, sign-out purge).
