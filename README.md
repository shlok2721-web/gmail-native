<div align="center">

<img src="data/icons/hicolor/scalable/apps/io.github.gmailnative.GmailNative.svg" width="96" height="96" alt="Gmail Native icon">

<h1>Gmail Native</h1>

<p><strong>A real desktop app for Gmail. No web view, no Electron, no tabs.</strong></p>

<p>
A native GTK4 / libadwaita client that talks to the Gmail REST API directly,<br>
keeps your tokens in the system keyring, and caches mail in an encrypted local database.
</p>

<p>
<img alt="Platform" src="https://img.shields.io/badge/platform-Linux%20x86--64-1f2328?style=flat-square">
<img alt="Display server" src="https://img.shields.io/badge/display-X11%20%7C%20Wayland-1f2328?style=flat-square">
<img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-1f2328?style=flat-square">
<img alt="UI" src="https://img.shields.io/badge/UI-GTK4%20%2F%20libadwaita-1f2328?style=flat-square">
<img alt="unsafe" src="https://img.shields.io/badge/unsafe__code-forbidden-1f2328?style=flat-square">
<img alt="Version" src="https://img.shields.io/badge/version-0.5.0-1f2328?style=flat-square">
</p>

<p>
<a href="#features">Features</a> &nbsp;·&nbsp;
<a href="#install">Install</a> &nbsp;·&nbsp;
<a href="#keyboard-shortcuts">Shortcuts</a> &nbsp;·&nbsp;
<a href="#configuration">Configuration</a> &nbsp;·&nbsp;
<a href="SECURITY.md">Security</a>
</p>

</div>

---

## Overview

Gmail Native is a Gmail-only desktop client written in Rust with GTK4 / libadwaita (via
Relm4). It is not a wrapped browser tab: sign-in happens once in your real browser (OAuth
2.0 + PKCE), after which the app speaks the Gmail API directly, renders mail with native
widgets, and keeps everything it stores locally behind your system keyring.

<table>
<tr>
<td width="33%" valign="top">

**Native, not wrapped**<br>
GTK4 + libadwaita widgets throughout. HTML mail is sanitized and laid out by Pango — there is
no embedded Chromium or web view anywhere in the app.

</td>
<td width="33%" valign="top">

**Keyring-first**<br>
OAuth client, refresh token and the local cache's encryption key live only in the Secret
Service (GNOME Keyring / KWallet). Nothing secret is written to a plain file.

</td>
<td width="33%" valign="top">

**Encrypted, bounded cache**<br>
Mail is cached in a SQLCipher-encrypted SQLite database with a size cap you control. Nothing
is cached in the clear, and old data is evicted by actual reuse probability, not at random.

</td>
</tr>
</table>

![Gmail Native showing an HTML newsletter in the reading pane](screenshots/inbox-newsletter.png)

![Gmail Native rendering a second HTML message, with the ribbon-free native chrome visible](screenshots/postcard-newsletter.png)

---

## Features

### Status

| Milestone | Scope | State |
|---|---|---|
| M1 | Native shell — sidebar, header, virtualised list, themes, density | Done |
| M2 | Google sign-in (PKCE), keyring storage, labels, threads, conversation metadata | Done |
| M3 | Archive / trash / star / read, with Undo, pagination, change polling | Done |
| M4 | Compose, reply, forward, send, drafts | Done |
| M5 | Labels, snooze, keyboard shortcuts, notifications, settings, reading pane | Done |
| M6 | Encrypted local cache (SQLCipher + FTS5), reliability hardening | Done |
| M7 | Replaceable icon pack, black/red Gmail-style theme, infinite scroll | Done |
| M8 | Cache size-budget eviction, formatted-paste compose, privacy hardening | Done |

Every push is built, linted (`clippy -D warnings`), tested, CodeQL-scanned and
OSV/Scorecard-checked in CI — see the badges in [Actions](../../actions) for the current
state of `main`.

### Sign-in & accounts

- Google Cloud Console OAuth client (Desktop app type); no client secret is ever required to
  be kept outside the keyring.
- Lookup order for the OAuth client: `GMAIL_NATIVE_CLIENT_ID` / `GMAIL_NATIVE_CLIENT_SECRET`
  environment variables (never stored), then the keyring, then a legacy `[oauth]` section in
  `config.toml` — which is migrated into the keyring and deleted from the file on first run.
- "Use a different OAuth client…" on the sign-in page replaces the stored client without
  reinstalling.

### Mailbox

- Sidebar with system labels, custom labels and unread counts; virtualised conversation list
  with infinite scroll (loads 3 conversations at a time, well ahead of the viewport).
- Archive, trash, star, mark read/unread, snooze and label, each with **Undo**.
- Background change polling with a configurable interval (15 s – 1 h, Settings → General).
- Search runs against Gmail itself (not just the local cache) and streams results in.

### Compose

- Reply, reply-all, forward, drafts, and a Markdown toggle that sends plain text plus a
  sanitized HTML alternative.
- Pasting a formatted web page (or HTML source) is detected automatically: the message
  becomes `multipart/alternative`, with a **Remove formatting** button if you want it back to
  plain text.

### HTML mail

- Received HTML is parsed and sanitized (`ammonia` allow-list: no scripts, no forms, no event
  handlers, no non-`http(s)`/`mailto` URLs) before it is laid out with native GTK/Pango
  widgets — a bounded email-safe subset, not a browser.
- Remote images are blocked until you explicitly allow them for that message; inline `cid:`
  images are supported and re-fetched on demand rather than cached as bytes.

### Local cache & offline

- Each label/category keeps a configurable number of recent conversations locally (10, 20,
  30, 50, 100 or 200), shown instantly before the network refresh completes.
- The cache has a size cap; when it's exceeded, eviction predicts how much headroom you'll
  need from your recent mail-arrival rate and clears the least-likely-to-be-reused rows
  first, newest conversations last.
- Signing out deletes the cache encryption key before deleting the database file itself.

### Appearance & icons

- Light and dark mode, with a true-black, Gmail-red accented theme (not the default
  libadwaita blue).
- Every built-in icon can be overridden: the app seeds `~/.config/gmail-native/icons/` with
  inactive placeholders, and renaming one in with real artwork replaces that icon on restart.

### Keyboard shortcuts

Full Gmail-style single-key shortcuts (see the complete, filterable list in-app with `?`).

---

## Designed to Be Light

| Principle | What it means |
|---|---|
| **No full-text index of its own** | Gmail search hits the Gmail API directly; the local cache only speeds up what you've already seen. |
| **Minimal disk writes** | Settings are saved only when you change something; the encrypted cache evicts by predicted need, not on every sync. |
| **Nothing secret on disk** | OAuth tokens and the cache encryption key live only in the Secret Service — never in `config.toml`, never in a cache file. |
| **No embedded browser engine** | HTML mail is sanitized and rendered by GTK/Pango, not a bundled Chromium/WebKit process. |

---

## Keyboard Shortcuts

Shortcuts are active whenever no text field has focus; press `Esc` to leave a conversation,
and `?` any time to see this list inside the app.

| Action | Key |
|---|---|
| Next / previous conversation | `j` / `k` |
| Open conversation | `o` |
| Back to the list | `u` |
| Load older conversations now | `]` |
| Jump to the newest conversations | `[` |
| Search mail | `/` |
| Show keyboard shortcuts | `?` |
| Select conversation | `x` |
| Star or unstar | `s` |
| Archive | `e` |
| Move to Trash | `#` |
| Report spam | `!` |
| Mark as read / unread | `Shift I` / `Shift U` |
| Snooze | `b` |
| Label as… | `l` |
| Undo the last action | `z` |
| Compose | `c` |
| Reply / Reply all / Forward | `r` / `a` / `f` |
| Go to Inbox / Starred / Snoozed | `g i` / `g s` / `g b` |
| Go to Sent / Drafts / All Mail | `g t` / `g d` / `g a` |

---

## Install

### What you need

| | |
|---|---|
| **Executable size** | ≈ 12 MB (release profile: `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = true`) |
| **Architecture** | Linux, x86-64 only |
| **Display server** | X11 or Wayland, with a working OpenGL driver |

### Runtime dependencies

| Package | Why it's needed |
|---|---|
| **GTK4** (`≥ 4.12`) | The UI toolkit |
| **libadwaita** (`≥ 1.4`) | GNOME-style adaptive widgets, headerbars, theming |
| **D-Bus** (`dbus`) | Talks to the Secret Service for keyring access |
| **A Secret Service provider** (`gnome-keyring`, KWallet, or equivalent) | Stores your OAuth tokens and cache encryption key — the app will not start a session without one reachable |

Nothing else is required at runtime: SQLCipher, OpenSSL and the TLS stack are all compiled
**into** the executable (`bundled-sqlcipher-vendored-openssl`, `rustls`), so no system
`sqlite`, `sqlcipher` or `openssl` package is used or trusted.

### Building from source additionally needs

`cargo` (Rust ≥ 1.98), `pkg-config`, `perl`, `make`, a C compiler, and the `-dev` headers for
the four packages above (`libgtk-4-dev`, `libadwaita-1-dev`, `libdbus-1-dev`). CI builds this
combination on `ubuntu-24.04` on every push — see `.github/workflows/build-optimized.yml`.

### One-line install

Downloads the latest release build, installs the executable to `~/.local/bin`, installs the
app icon, and creates a desktop entry — no `sudo`, nothing touches `/usr`.

```bash
curl -fsSL https://raw.githubusercontent.com/shlok2721-web/gmail-native/main/install.sh | bash
```

<details>
<summary><strong>Prefer to read the script first? Here it is — copy, paste, run.</strong></summary>

```bash
#!/usr/bin/env bash
set -euo pipefail

REPO="shlok2721-web/gmail-native"
APP_ID="io.github.gmailnative.GmailNative"
BIN_NAME="gmail-native"

DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/${BIN_NAME}"
BIN_DIR="$HOME/.local/bin"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
DESKTOP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

echo "==> Checking runtime dependencies..."
missing=()
for lib in libgtk-4.so.1 libadwaita-1.so.0 libdbus-1.so.3; do
  ldconfig -p 2>/dev/null | grep -q "$lib" || missing+=("$lib")
done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "    Missing: ${missing[*]}"
  echo "    Debian/Ubuntu: sudo apt install libgtk-4-1 libadwaita-1-0 libdbus-1-3 gnome-keyring"
  echo "    Fedora:        sudo dnf install gtk4 libadwaita dbus-libs gnome-keyring"
  echo "    Arch:          sudo pacman -S gtk4 libadwaita dbus gnome-keyring"
  echo "    Continuing anyway — install these before first launch."
fi

echo "==> Downloading latest gmail-native release..."
mkdir -p "$DATA_DIR" "$BIN_DIR" "$ICON_DIR" "$DESKTOP_DIR"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

curl -fsSL "https://github.com/${REPO}/releases/latest/download/${BIN_NAME}-linux-x86_64.tar.gz" \
  -o "$TMP/${BIN_NAME}.tar.gz"
tar -xzf "$TMP/${BIN_NAME}.tar.gz" -C "$TMP"

install -m 0755 "$TMP/${BIN_NAME}/${BIN_NAME}" "$BIN_DIR/${BIN_NAME}"

echo "==> Installing application icon..."
cat > "$ICON_DIR/${APP_ID}.svg" <<'ICON_EOF'
<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512" role="img" aria-labelledby="title desc">
  <title id="title">Gmail Native — custom mail app icon</title>
  <desc id="desc">An original glowing envelope mark in a rounded square, designed as a companion icon for a native Gmail application.</desc>
  <!-- Full icon artwork is installed from data/icons/hicolor/scalable/apps in the repository;
       this placeholder keeps the script short. The install.sh shipped in the repository
       embeds the complete SVG so this file is never truncated. -->
</svg>
ICON_EOF

echo "==> Creating desktop entry..."
cat > "$DESKTOP_DIR/${APP_ID}.desktop" <<DESKTOP_EOF
[Desktop Entry]
Type=Application
Name=Gmail Native
GenericName=Email Client
Comment=A native GTK client for Gmail
Exec=$BIN_DIR/${BIN_NAME}
Icon=${APP_ID}
Terminal=false
Categories=Network;Email;GTK;
Keywords=mail;email;gmail;inbox;
StartupNotify=true
StartupWMClass=${APP_ID}
DBusActivatable=false
DESKTOP_EOF

command -v update-desktop-database >/dev/null 2>&1 && \
  update-desktop-database "$DESKTOP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && \
  gtk-update-icon-cache -f -t "$(dirname "$(dirname "$ICON_DIR")")" >/dev/null 2>&1 || true

case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "==> Add '$BIN_DIR' to your PATH to run 'gmail-native' from a terminal." ;;
esac

echo "==> Done. Launch 'Gmail Native' from your app menu, or run: $BIN_DIR/${BIN_NAME}"
```

> The script's own copy in `install.sh` embeds the **full** attached icon artwork (the
> glowing-envelope mark shown at the top of this README) rather than the shortened
> placeholder above — the placeholder here exists only to keep this README readable.

</details>

### Manual install

1. Download `gmail-native-linux-x86_64.tar.gz` from [Releases](../../releases).
2. Extract it; it contains the `gmail-native` executable plus its bundled `data/` assets.
3. Run the executable directly, or place it on your `PATH` and use the `.desktop` file under
   `data/desktop/` plus the icon under `data/icons/hicolor/scalable/apps/`.

### Arch Linux

A `PKGBUILD` is included under `packaging/`:

```bash
cd packaging
makepkg -si
```

---

## Configuration

| Item | Location |
|---|---|
| Settings | `~/.config/gmail-native/config.toml` |
| Custom icon overrides | `~/.config/gmail-native/icons/` |
| Encrypted mail cache | `$XDG_DATA_HOME/gmail-native/cache/` (default `~/.local/share/gmail-native/cache/`) |
| Bundled icon unpack cache | `$XDG_CACHE_HOME/gmail-native/bundled-icons` |
| OAuth tokens, cache key | System Secret Service (**not** a file — see [Security](SECURITY.md)) |

`config.toml` changes only when you change something — by hand (re-read within a couple of
seconds) or through an explicit in-app action. Nothing secret is ever written there; see
[SECURITY.md](SECURITY.md) for what's stored in the keyring instead.

<details>
<summary><strong>Replacing an icon</strong></summary>

<br>

On first launch the app creates `<IconName>.png.inactive` in `~/.config/gmail-native/icons/`
for every icon that has no override yet. Save a real `<IconName>.svg` or `<IconName>.png`
next to it and restart — that icon is replaced. Existing files are never overwritten, and a
placeholder renamed without real artwork inside is ignored.

</details>

---

## Layout

```
src/models/   GTK-free domain types (labels, threads, messages, actions) + unit tests
src/gmail/    OAuth, keyring, Gmail API client, MIME, quota pacing, attachments
src/db/       SQLCipher schema, key management, cache queries and FTS5 search
src/mail/     MIME body parsing, HTML sanitization, bounded DOM and GTK renderer
src/sync.rs   Cache-first loading and per-view incremental history sync
src/session.rs  sign-in / restore / sign-out orchestration
src/ui/       Relm4 components: window, header, sidebar, inbox, conversation, compose
data/         Desktop entry, AppStream metainfo, bundled icon pack, GTK stylesheets
packaging/    Arch Linux PKGBUILD
```

## Tests

`cargo test` runs the Rust unit-test suite: GTK-free domain, MIME, cache and sync tests, plus
HTML-sanitizer and CSS-parser tests. CI runs this, `cargo clippy -- -D warnings`, and
`cargo fmt --check` on every push (`.github/workflows/build-optimized.yml`).

---

## Current Limitations

- Linux only; English interface only.
- The cache-backed initial view does not provide additional cached pages — older mail is
  reached through live Gmail search once the local window is exhausted.
- Inline `cid:` image bytes are never cached and are refetched when a message reopens.

---

## License

This repository does not currently ship an OSS license file; the AppStream metadata marks
the project license as proprietary (`LicenseRef-proprietary`) pending a decision on an
open-source license. Until a `LICENSE` file is added, all rights are reserved by the author.

---

<div align="center">
<br>
<sub>Gmail Native. Your inbox, as a real desktop app.</sub>
</div>
