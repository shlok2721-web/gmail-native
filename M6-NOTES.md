# M6 reliability and release notes

**Code-only delivery. No compile, `cargo check`, build, Clippy run, or test execution was performed for this source revision.** The items below describe the implementation present in the tree, not a claim that it has passed a compiler or runtime test.

## Implemented in the current source tree

- **Encrypted per-account cache.** SQLCipher-backed SQLite database; a random 32-byte key is kept in the desktop Secret Service (`src/db/key.rs`). Mailbox membership is stored separately from thread/message records, allowing each view to keep its own newest-N cap. Cache errors are best-effort and do not replace Gmail errors.
- **Cache-first mailbox loading.** Cache snapshots display before network refresh; fresh pages are emitted in batches. The settings page controls the number of conversations retained per mailbox/category view. Cached views intentionally expose one retained page rather than a pagination token: older mail remains available through Gmail search.
- **Incremental history sync.** A history cursor is persisted per cached view, so polling one mailbox cannot advance another mailbox's cursor. Changed threads are fetched in batches, re-evaluated against the current view, re-sorted and capped. Expired cursors take the full-resync path.
- **Cache-first conversations and message bodies.** Conversation metadata can render before Gmail refresh; bodies are emitted from cache first. Bodies containing `cid:` references are fetched again because inline image bytes are intentionally not stored in SQLite.
- **HTML email rendering.** Only a real HTML MIME part is used; generated HTML from a plain-text part is not treated as authored HTML. The original HTML is bounded and sanitized before storage, then sanitized again before rendering. The renderer projects a bounded HTML5 DOM into native GTK widgets and uses Pango only for text styling. It is not a browser engine: CSS selectors, external stylesheets, scripts, forms, frames, remote fonts, and general layout CSS are unsupported.
- **HTML security and privacy.** Ammonia has an explicit tag, attribute, URL-scheme and inline-style-property allow-list. Remote images are blocked until the user opts in for that message. Fetches use a separate HTTPS-only client with no Gmail bearer token, a redirect limit, timeout, MIME allow-list and 5 MB response cap. `cid:` images are read from the bounded MIME parts; they are not listed as ordinary attachments.
- **Markdown composition.** The compose toolbar has a Markdown toggle. Markdown drafts retain their mode, and sent messages contain a plain-text body plus a sanitized HTML alternative with the `X-Gmail-Native-Markdown: 1` marker. The marker prevents the app from describing its own generated alternative as lossy HTML.
- **Build prerequisites.** SQLCipher's vendored OpenSSL path needs `perl`, `make`, and a C compiler at build time. The Arch `PKGBUILD` and Linux workflow list those prerequisites; they are not runtime dependencies.

## Design decisions and limits

- **SQLCipher rather than plaintext SQLite.** `bundled-sqlcipher-vendored-openssl` builds SQLCipher and the required OpenSSL from source. The database key is random, per-account, and stored only in Secret Service. Sign-out and token-expiry cleanup delete the key before unlinking the database. If deletion is interrupted after key removal, the remaining database is ciphertext without its key.
- **Pure-Rust HTML stack.** `html5ever` / `markup5ever_rcdom`, `ammonia`, and `cssparser` avoid unsafe FFI and preserve `unsafe_code = "forbid"`. GTK/Pango remains responsible for layout and drawing; no embedded browser or full CSS engine is introduced.
- **HTML subset.** Inline style properties are restricted to colour, background colour, font weight/style/size, text decoration and alignment. `<style>` blocks and CSS selectors are removed, not interpreted. Dynamic background colours are capped per process. Rendering has DOM depth, node-count, element-count, table-row and column limits.
- **Remote images.** Block by default and consent per message. Consent and decoded textures are process-local and cleared on session teardown. Remote requests upgrade HTTP image URLs to HTTPS and never reuse the Gmail API client or its credentials.
- **Inline images.** Only PNG, JPEG, GIF and WebP CID images are retained, with per-image and aggregate byte caps. They are not persisted in the cache; a cached body containing a CID reference is refetched to restore its inline images.
- **Cache cap and paging.** The cache stores only the newest configured number of conversations per view. A cache-backed initial view has no next-page token by design; older messages should be found through Gmail search instead of silently pretending the cache is a complete mailbox.
- **Search.** FTS5 is external-content over message fields. Search-result conversations may not have a normal `threads` row, so cache writes for those are best-effort and must not break display.
- **Packaging.** Distribution target is the Arch package (`packaging/PKGBUILD`). No AppImage is planned; no Outlook or non-Gmail account support is intended.

## Still open

- Screen-reader pass (Orca), high-contrast review, visible-focus and keyboard-navigation audit across the new HTML widgets and settings.
- Integration testing against real Gmail accounts for MIME edge cases, inline-image CID variations, history pagination/expiry, account switching and sign-out while requests are in flight.
- Confirm SQLCipher first-run creation, cache reopen, migration recovery and Secret Service failure handling on supported desktop environments.
- Review HTML rendering against a representative corpus of Gmail messages, especially deeply nested tables, malformed MIME, Pango markup edge cases, and very long messages.
- Dividers position persistence; filters / vacation / signature editing (extra scopes); label colours and nested labels; send-later; notification action buttons.
- Google verification for `gmail.modify`, privacy policy and OAuth-client distribution decision.

## Risky calls that remain unverified

Nothing has been compiled for this revision. These are the most important build/runtime edges to validate:

1. `rusqlite 0.32` with `bundled-sqlcipher-vendored-openssl`, including vendored OpenSSL build tooling and SQLCipher linkage.
2. The FTS5 external-content table and its insert/update/delete triggers in `src/db/schema.rs`.
3. `cssparser 0.34` declaration parser and CSS token APIs in `src/mail/html/style.rs`; API shapes were checked against the crate source, but not compiler-verified in this project.
4. `html5ever 0.40` / `markup5ever_rcdom 0.40` parser and `NodeData` API usage.
5. Ammonia builder configuration and the disjoint `clean_content_tags` / allowed-tag sets; ammonia deliberately panics on overlapping tag sets.
6. Pango markup nesting (`<a>` with `<span>`), relative-size keyword behaviour, and GTK label link activation/selectability.
7. `mail-parser 1.0.2` MIME view accessors and custom-header lookup, plus `mail-builder 2.0.1` multipart/alternative and typed custom-header serialization.
8. Relm4 event ordering for multiple cache/fresh `PageLoaded` updates under one generation and repeated `ShowPage` updates.
9. First-run DB key creation, interrupted sign-out/cache wipe, and concurrent `Session` clones retaining SQLite handles.
10. Dynamic GTK CSS provider updates for bounded email background colours and image texture invalidation on sign-out.

## What to test first after the first successful build

1. `cargo test sync::` and the DB/cache tests, especially upsert, membership replacement, FTS triggers and per-view history cursors.
2. Sanitizer tests and CSS parser tests in `mail::html::sanitize` / `mail::html::style`.
3. MIME parser tests for real HTML-only parts, CID attachments, attachment indices, and the Markdown MIME round-trip.
4. First launch with an empty keyring/cache; then restart and confirm the cache opens with the existing key.
5. Sign out and auth-expiry cleanup; confirm the key is removed before the database and in-memory remote-image consent/textures are forgotten.
6. Open a mailbox offline, open a cached conversation, then reconnect and observe cache-first rendering followed by fresh updates.
7. Test remote-image privacy: no request before consent, HTTPS-only request after consent, and no Gmail Authorization header on image requests.
8. Validate a set of real Gmail messages containing nested tables, CID images, links, signatures and unusual HTML against the GTK/Pango renderer.
