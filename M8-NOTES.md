# M8 notes: cache budget, formatted paste, privacy hardening

**Verification status.** A full `cargo check --all-targets` (Rust 1.97) was run mid-way. It
reported exactly one error (a wrong `ContentFormats` method name), which was then fixed by
reading the gdk4 source. Everything after that point (this document's privacy items) and the
borrow-checker pass over the new code have **not** been compiled, and no test has been run.
Run `cargo test` first; the new tests are in `db::budget`, `db::cache::size_cap_tests`,
`mail::outgoing`, `mail::html::sanitize` and `gmail::mime`.

## 1. Cache size cap with predicted headroom

Old behaviour: over the limit, delete 25 *random* conversations at a time (including the
newest inbox rows) until under it. The next sync pushed it over again, so it evicted on
nearly every write; the file size ignored the WAL; nothing was learned.

New behaviour (`db/budget.rs`, `db/cache.rs`):

    trigger  : used > L
    target   : T = L - clamp((mu + 2*sigma) * 900 s, max(1 MiB, 2% L), 30% L)
    to free  : used - T

`mu`/`sigma` are an EWMA (alpha 0.2) of the bytes/second the file grew by in 5 s windows, so
the margin is sized to how fast mail is actually arriving, with two standard deviations of
safety and a 15-minute horizon. A measured ratio `k = file bytes freed / payload bytes removed`
(also EWMA) converts "bytes to free" into "rows to delete", so the first round lands near `T`.

What goes first is chosen by reuse probability per byte,
`p = 2^(-age/3 days) / (1 + rank/20)`, lowest `p/bytes` first, in stages:

0. orphan threads (older than 10 min) 1. message bodies and attachment lists
2. per-message headers of old conversations 3. deepest list positions (last resort; also
clears the lists' history cursors so the next sync is a full one).

Thread rows and list order survive stages 0-2, so lists still open instantly; a stripped body
is re-fetched when the message is opened. Rows touched in the last 2 minutes are never
evicted, and the first 10 positions of every list go last. Opening a conversation refreshes
`cached_at` (true LRU). Also: caps below 8 MB are raised to 8 MB (a smaller one cannot be
met by an encrypted DB and would thrash), `journal_size_limit` bounds the WAL, and the WAL is
checkpointed and truncated during eviction.

## 2. Pasting formatted HTML

Cause: the body is a `gtk::TextView`, which reads only `text/plain` from the clipboard, so a
page copied from a browser lost its layout; and HTML source pasted as text was sent as text.

Fix: `paste-clipboard` is intercepted. If the clipboard has `text/html` with real structure
(images, tables, headings, links, lists, several blocks), or the pasted text is an HTML
document, the message becomes formatted:

* `mail::outgoing` decodes the clipboard (UTF-8/UTF-16/CF_HTML), inlines `<style>` rules and
  resolves `var(--x)` with `css-inline`, sanitizes with the new outgoing allow-list
  (`sanitize_outgoing`), and derives the plain-text twin.
* The message is sent as `multipart/alternative` (`text/plain` + `text/html`) with the header
  `X-Gmail-Native-Html: 1`; reopening the draft restores the formatted body.
* The text box then shows the plain-text twin read-only, with a banner and a
  **Remove formatting** button (a body that is half-edited, half-pasted cannot be kept honest).
  Text before/after the cursor at paste time is kept around the pasted block.
* Copying a single word or sentence from a web page still pastes as plain text.

Limits: layout CSS that mail clients do not support (flex, grid, `position`, CSS gradients in
some clients) is dropped or ignored by the recipient's client; text placed over a background
image can lose contrast if the client ignores the image. `<body>` styling is not carried
over. Pages are capped at 1.5 MB of HTML.

## 3. Privacy and security fixes

* **`profiles.sqlite3` was world-readable and unencrypted**, keyed by e-mail address (yours
  and, with sender photos on, your correspondents'). Now: owner-only directory and files
  (also `-wal`/`-shm`), `secure_delete`, and at sign-out every thumbnail not belonging to a
  still-signed-in account is deleted (`profiles::retain_only`).
* **`config.toml` (list of signed-in accounts) was written with the default umask.** Now
  written with `store::write_private` (0600, directory 0700, atomic).
* Cache database files and their `-wal`/`-shm` are now 0600 as well (the directory already was).
* **Unchecked link scheme**: the "button" rendering of an e-mail link passed its href to the
  desktop without the `http/https/mailto` check the inline links use. Both now share
  `is_openable_link`.
* **New attack surface closed up front**: the CSS inliner is built without its `http`/`file`
  features, so a pasted `<link rel=stylesheet href=file:///...>` can neither read a local
  file nor trigger a request; outgoing `style` values are scrubbed (no `url()` other than
  http(s), no `expression()`, `javascript:`, `behavior`, CSS escapes or comments), and
  `file:`, `data:`, `cid:` and `javascript:` URLs are removed from pasted HTML.
* `secure_delete` is on for the mail cache, so evicted bodies are overwritten, not left in
  free pages.

Reviewed and found fine: OAuth (PKCE S256, random `state`, loopback listener, no token or body
logging), token/DB key in the Secret Service, HTTPS-only HTTP client, remote images blocked until
consent without the Gmail token, Gravatar lookup opt-in and HTTPS-only.
Left as is, by design: with "Show sender photos" on, a hash of each sender address and your IP
go to gravatar.com.
