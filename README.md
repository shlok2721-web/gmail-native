<div align="center">

<img src="data/icons/hicolor/scalable/apps/io.github.gmailnative.GmailNative.svg" width="96" height="96" alt="Gmail Native icon">

<h1>Gmail Native</h1>

<p><strong>A small, private desktop app for Gmail. No web view, no Electron, no tabs.</strong></p>

<p>
One native executable for Linux, Windows and macOS. It talks to the Gmail REST API directly,<br>
keeps your tokens in the system keyring and caches mail in an encrypted local database.
</p>

<p>
<img alt="Platforms" src="https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS-1f2328?style=flat-square">
<img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-1f2328?style=flat-square">
<img alt="UI" src="https://img.shields.io/badge/UI-egui-1f2328?style=flat-square">
<img alt="unsafe" src="https://img.shields.io/badge/unsafe__code-forbidden-1f2328?style=flat-square">
<img alt="Version" src="https://img.shields.io/badge/version-0.5.0-1f2328?style=flat-square">
</p>

<p>
<a href="#features">Features</a> &nbsp;·&nbsp;
<a href="#install">Install</a> &nbsp;·&nbsp;
<a href="#platform-notes">Platform notes</a> &nbsp;·&nbsp;
<a href="#rich-html-rendering-with-blitz-optional">Blitz rich view</a> &nbsp;·&nbsp;
<a href="#credits">Credits</a> &nbsp;·&nbsp;
<a href="SECURITY.md">Security</a>
</p>

</div>

---

## Overview

Gmail Native is a Gmail-only desktop client written in Rust with [egui](https://github.com/emilk/egui).
It is not a wrapped browser tab: sign-in happens once in your real browser (OAuth 2.0 + PKCE),
after which the app speaks the Gmail API directly and draws mail itself. The design goal is
**small and security-first**: few moving parts, a minimal interface, and nothing secret on disk.

<table>
<tr>
<td width="33%" valign="top">

**One binary, every desktop**<br>
The same code runs on Linux (X11 and Wayland), Windows 10/11 and macOS (Apple silicon and
Intel). No GTK, no Qt, no WebView, no system SQLite or OpenSSL.

</td>
<td width="33%" valign="top">

**Keyring-first**<br>
OAuth client, refresh token and the cache encryption key live only in the OS keyring (Secret
Service, Windows Credential Manager, macOS Keychain). If none is available the app refuses to
start a session instead of falling back to a plain file.

</td>
<td width="33%" valign="top">

**Encrypted, bounded cache**<br>
Mail is cached in a SQLCipher-encrypted SQLite database with a size cap you control. Signing
out deletes the key before the database.

</td>
</tr>
</table>

![Gmail Native showing an HTML newsletter in the reading pane](screenshots/inbox-newsletter.png)

![Gmail Native rendering a second HTML message](screenshots/postcard-newsletter.png)

---

## Features

- **Sign-in:** Google Cloud OAuth client (Desktop app type), PKCE, loopback redirect. Lookup
  order for the client: `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET` environment
  variables (never stored), then the keyring.
- **Mailbox:** system and custom labels with unread counts, virtualised conversation list with
  infinite scroll, archive / trash / star / read / snooze / label, each with **Undo**, change
  polling with a configurable interval, and search that runs against Gmail itself.
- **Compose:** reply, reply-all, forward, drafts, a Markdown toggle (plain text plus a
  sanitized HTML alternative) and formatted-paste detection with a **Remove formatting** button.
- **HTML mail:** sanitized with an allow-list, then drawn by the built-in lightweight renderer.
  Remote images stay blocked until you allow them for that message; inline `cid:` images are
  fetched on demand. An optional [Blitz rich view](#rich-html-rendering-with-blitz-optional)
  renders complex newsletters more faithfully.
- **Offline-friendly cache:** a configurable number of recent conversations per label is shown
  instantly while the network refresh runs; old data is evicted by predicted reuse.
- **Background mode:** closing the window can leave a tiny headless notifier running that
  shows new-mail notifications.
- **Keyboard-driven:** Gmail-style single-key shortcuts (press `?` in the app).

### Keyboard shortcuts

Active whenever no text field has focus; `Esc` leaves a conversation and `?` shows this list.

| Action | Key | Action | Key |
|---|---|---|---|
| Next / previous conversation | `j` / `k` | Archive | `e` |
| Open conversation | `o` | Move to Trash | `#` |
| Back to the list | `u` | Report spam | `!` |
| Search mail | `/` | Mark read / unread | `Shift I` / `Shift U` |
| Select conversation | `x` | Snooze | `b` |
| Star or unstar | `s` | Label as… | `l` |
| Compose | `c` | Undo | `z` |
| Reply / Reply all / Forward | `r` / `a` / `f` | Go to Inbox / Starred / Snoozed | `g i` / `g s` / `g b` |
| Older / newest conversations | `]` / `[` | Go to Sent / Drafts / All Mail | `g t` / `g d` / `g a` |

---

## Install

### Download a release

Grab the archive for your system from [Releases](../../releases). Each archive has a matching
`.sha256` file and the release also carries a combined `SHA256SUMS`.

| System | Archive |
|---|---|
| Linux x86-64 (glibc 2.35+) | `gmail-native-linux-x86_64.tar.gz` |
| Linux arm64 (glibc 2.35+) | `gmail-native-linux-aarch64.tar.gz` |
| Windows 10/11 x86-64 | `gmail-native-windows-x86_64.zip` |
| macOS Apple silicon | `gmail-native-macos-arm64.tar.gz` |
| macOS Intel | `gmail-native-macos-x86_64.tar.gz` |

Verify before running, for example `sha256sum -c gmail-native-linux-x86_64.tar.gz.sha256`
(Linux), `shasum -a 256 -c …` (macOS) or `Get-FileHash` (Windows).

### One-line installers

They download the latest release for your machine, **verify its SHA-256 checksum**, and install
into your home directory. No `sudo` or administrator rights.

```bash
# Linux and macOS
curl -fsSL https://raw.githubusercontent.com/shlok2721-web/gmail-native/main/install.sh | bash
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/shlok2721-web/gmail-native/main/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

Prefer to read first? Both scripts are short: [`install.sh`](install.sh), [`install.ps1`](install.ps1).
The checksum is published beside the archive, so it catches corrupted downloads but not a
compromised release; if that matters to you, build from source.

### Build from source

You need Rust **1.98 or newer**, a C compiler, `make` and `perl` (SQLCipher and OpenSSL are built
from source and linked in statically). No GTK, libadwaita or D-Bus development packages.

```bash
git clone https://github.com/shlok2721-web/gmail-native
cd gmail-native
cargo build --release --locked
# the binary is target/release/gmail-native  (gmail-native.exe on Windows)
```

Arch Linux users can use the `PKGBUILD` in [`packaging/`](packaging/).

---

## Platform notes

| | Linux | Windows | macOS |
|---|---|---|---|
| Window system | X11 or Wayland, loaded at run time, plus a working OpenGL driver | Native | Native |
| Secret storage | Any Secret Service provider: GNOME Keyring, KWallet, KeePassXC | Credential Manager | Keychain |
| Settings | `~/.config/gmail-native/` | `%APPDATA%\gmail-native\` | `~/Library/Application Support/gmail-native/` |
| Encrypted cache | `~/.local/share/gmail-native/` | `%APPDATA%\gmail-native\` | `~/Library/Application Support/gmail-native/` |
| Notifications | Any `org.freedesktop.Notifications` daemon | Windows toast | Notification Center |
| File dialogs | `xdg-desktop-portal` | Native | Native |

- **Linux:** the binary links only glibc, so it runs on any mainstream distribution from the
  last few years (Debian 12+, Ubuntu 22.04+, Fedora, Arch, openSUSE, …).
  Minimal window managers need a Secret Service provider running (for example
  `keepassxc`, `gnome-keyring` or `kwalletd`) and, for the attachment "Save as" dialog, an
  `xdg-desktop-portal` backend. Fonts are found wherever your distribution keeps them.
- **Windows:** the binary is not code-signed, so SmartScreen may warn on first launch.
- **macOS:** the binary is not notarised. If Gatekeeper blocks a downloaded copy, run
  `xattr -d com.apple.quarantine gmail-native` once (the installer script is not affected).

---

## Rich HTML rendering with Blitz (optional)

The default HTML view is a small, bounded, email-safe renderer. For layout-heavy newsletters
you can build a variant that also offers a **Rich view** button on each message, powered by
[**Blitz**](https://github.com/DioxusLabs/blitz) (the Stylo CSS engine from Firefox/Servo, Taffy
layout, Parley text shaping and the Vello CPU rasteriser):

```bash
cargo build --release --locked --features blitz
```

It is off by default and built for safety rather than convenience:

- **Isolated.** Blitz never runs inside the mail client. Each render happens in a short-lived
  child process (the same executable started with an internal flag) that has no account, keyring
  or database access, and the parent enforces limits on input size, output size and wall-clock
  time (15 s). A crash or hang in the engine costs one message's rich view, not your session.
- **Sanitized input only.** The engine only ever sees HTML that went through the same allow-list
  sanitizer, with images and `url(...)` values removed on top. It is given no network provider,
  so it cannot fetch anything.
- **A picture, not a page.** The result is a bitmap: images are not shown and links are not
  clickable in rich view. One click returns to the standard view.
- **Experimental.** Blitz is still in beta, so its crates are pinned to one exact, mutually
  compatible release set (see `Cargo.toml`). Building it needs `libfontconfig1-dev` (Debian/Ubuntu)
  or `fontconfig-devel` (Fedora) on Linux. CI builds and tests this variant in a separate,
  non-blocking job.

---

## Configuration

`config.toml` in the settings directory above changes only when you change something (by hand,
re-read within a couple of seconds, or through an in-app action). Nothing secret is ever written
there. User icon overrides live in `icons/` next to it.

---

## Layout

```
src/models/       Plain domain types (labels, threads, messages, actions) + unit tests
src/gmail/        OAuth, keyring access, Gmail API client, MIME, quota pacing, attachments
src/db/           SQLCipher schema, key management, cache queries and FTS5 search
src/mail/         MIME body parsing, HTML sanitization, bounded DOM
src/gui/          egui interface: window, sidebar, list, conversation, compose, settings
src/rich_render.rs  Optional Blitz renderer and its isolated child process (feature `blitz`)
src/notifier.rs   Headless new-mail notifier
data/             Desktop entry, AppStream metainfo, application icon
packaging/        Arch Linux PKGBUILD
```

## Tests and CI

Every push runs, on GitHub Actions: `cargo fmt` and `cargo clippy --fix` (fixes are committed back
to the branch) followed by strict `clippy -D warnings`, the test suite on Linux, Windows and macOS, release builds for five targets, CodeQL, OSV-Scanner and
OpenSSF Scorecard. Pushing a `v*` tag publishes the archives and `SHA256SUMS` as a release.
Logs of each job are uploaded as artifacts.

## Current limitations

- English interface only.
- Older mail beyond the local window is reached through live Gmail search.
- Inline `cid:` image bytes are never cached and are refetched when a message reopens.
- The optional rich view shows no images and no clickable links.

---

## Credits

Gmail Native stands on a lot of excellent open-source work. Thank you to every author and
maintainer below, and to all the transitive dependencies listed in `Cargo.lock` that are not
named here.

| Project | Used for |
|---|---|
| [egui / eframe](https://github.com/emilk/egui) (Emil Ernerfeldt and contributors) | The whole user interface and window/OpenGL integration |
| [egui-phosphor](https://github.com/amPerSAND/egui-phosphor) and [Phosphor Icons](https://phosphoricons.com) | Icon font |
| [**Blitz**](https://github.com/DioxusLabs/blitz) (DioxusLabs), [Stylo](https://github.com/servo/stylo) (Servo), [Taffy](https://github.com/DioxusLabs/taffy), [Parley](https://github.com/linebender/parley) and [Vello](https://github.com/linebender/vello) (Linebender), [AnyRender](https://github.com/DioxusLabs/anyrender) | Optional rich HTML rendering |
| [Rust](https://www.rust-lang.org) and the [Tokio](https://github.com/tokio-rs/tokio) async runtime | Language, toolchain, networking runtime |
| [reqwest](https://github.com/seanmonstar/reqwest) and [rustls](https://github.com/rustls/rustls) | HTTPS client and TLS |
| [rusqlite](https://github.com/rusqlite/rusqlite), [SQLCipher](https://github.com/sqlcipher/sqlcipher) (Zetetic) and [OpenSSL](https://www.openssl.org) | Encrypted local cache |
| [ammonia](https://github.com/rust-ammonia/ammonia) | HTML sanitization |
| [html5ever / markup5ever_rcdom](https://github.com/servo/html5ever) and [cssparser](https://github.com/servo/rust-cssparser) (Servo) | HTML and CSS parsing |
| [css-inline](https://github.com/Stranger6667/css-inline) | CSS inlining for sent HTML |
| [html2text](https://github.com/jugglerchris/rust-html2text) | Plain-text alternative of HTML |
| [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark) | Markdown compose mode |
| [mail-parser](https://github.com/stalwartlabs/mail-parser) and [mail-builder](https://github.com/stalwartlabs/mail-builder) (Stalwart Labs) | Reading and building MIME messages |
| [keyring-rs](https://github.com/open-source-cooperative/keyring-rs) (`keyring-core` and the Secret Service, Windows and Apple stores) | Secure token storage |
| [jiff](https://github.com/BurntSushi/jiff) (Andrew Gallant) | Dates and times |
| [notify-rust](https://github.com/hoodie/notify-rust) | Desktop notifications |
| [rfd](https://github.com/PolyMeilex/rfd) | Native file dialogs |
| [open](https://github.com/Byron/open-rs) | Opening links in the default browser |
| [image](https://github.com/image-rs/image) | Image decoding |
| [serde](https://github.com/serde-rs/serde), [toml](https://github.com/toml-rs/toml), [tracing](https://github.com/tokio-rs/tracing), [thiserror](https://github.com/dtolnay/thiserror), [url](https://github.com/servo/rust-url), [dirs](https://github.com/soc/dirs-rs) | Serialisation, config, logging, errors, URLs, platform directories |
| [base64](https://crates.io/crates/base64), [sha2](https://crates.io/crates/sha2), [rand](https://crates.io/crates/rand), [bytes](https://crates.io/crates/bytes), [mime_guess](https://crates.io/crates/mime_guess) | Encoding, hashing, randomness, buffers, MIME types |

If you spot a project that should be credited here, please open an issue or a pull request.

---

## Licence

[![License: PolyForm Noncommercial 1.0.0](https://img.shields.io/badge/License-PolyForm--Noncommercial-blue.svg)](https://polyformproject.org/licenses/noncommercial/1.0.0)

Each dependency keeps its own licence; see the linked projects.

---

<div align="center">
<br>
<sub>Gmail Native. Your inbox, as a real desktop app.</sub>
</div>
