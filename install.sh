#!/usr/bin/env bash
# Gmail Native — one-line installer.
# Downloads the latest release build, installs it to ~/.local/bin, installs the
# app icon and a desktop entry. No sudo, nothing touches /usr.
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
command -v notify-send >/dev/null 2>&1 || {
  echo "    Missing: notify-send (needed only for the background helper's notifications)"
  echo "    Debian/Ubuntu: sudo apt install libnotify-bin"
  echo "    Fedora:        sudo dnf install libnotify"
  echo "    Arch:          sudo pacman -S libnotify"
}

echo "==> Downloading latest gmail-native release..."
mkdir -p "$DATA_DIR" "$BIN_DIR" "$ICON_DIR" "$DESKTOP_DIR"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

curl -fsSL "https://github.com/${REPO}/releases/latest/download/${BIN_NAME}-linux-x86_64.tar.gz" \
  -o "$TMP/${BIN_NAME}.tar.gz"
tar -xzf "$TMP/${BIN_NAME}.tar.gz" -C "$TMP"

install -m 0755 "$TMP/${BIN_NAME}/${BIN_NAME}" "$BIN_DIR/${BIN_NAME}"
# The GTK-free background helper (src/bin/notifier.rs). Older release tarballs built
# before this feature won't have it; the app still runs fine, just without the
# low-memory background mode (closing the window will simply quit instead).
if [ -f "$TMP/${BIN_NAME}/${BIN_NAME}-notifier" ]; then
  install -m 0755 "$TMP/${BIN_NAME}/${BIN_NAME}-notifier" "$BIN_DIR/${BIN_NAME}-notifier"
fi

echo "==> Installing application icon..."
cat > "$ICON_DIR/${APP_ID}.svg" <<'ICON_EOF'
<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512" role="img" aria-labelledby="title desc">
  <title id="title">Gmail Native — custom mail app icon</title>
  <desc id="desc">An original glowing envelope mark in a rounded square, designed as a companion icon for a native Gmail application.</desc>
  <defs>
    <linearGradient id="tile" x1="70" y1="42" x2="440" y2="480" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#17243d"/>
      <stop offset=".55" stop-color="#101827"/>
      <stop offset="1" stop-color="#211b3b"/>
    </linearGradient>
    <linearGradient id="envelope" x1="112" y1="156" x2="401" y2="365" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#67e8f9"/>
      <stop offset=".34" stop-color="#6488ff"/>
      <stop offset=".68" stop-color="#b17cff"/>
      <stop offset="1" stop-color="#ff8a9b"/>
    </linearGradient>
    <linearGradient id="fold" x1="128" y1="180" x2="383" y2="319" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#d7fbff"/>
      <stop offset=".48" stop-color="#d8d2ff"/>
      <stop offset="1" stop-color="#ffd4dc"/>
    </linearGradient>
    <linearGradient id="lower" x1="150" y1="274" x2="363" y2="374" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#3bc8e8"/>
      <stop offset=".52" stop-color="#8c7cff"/>
      <stop offset="1" stop-color="#ff789d"/>
    </linearGradient>
    <filter id="ambient" x="-45%" y="-45%" width="190%" height="190%">
      <feGaussianBlur stdDeviation="22" result="blur"/>
      <feColorMatrix in="blur" type="matrix"
        values="1 0 0 0 0.18  0 1 0 0 0.22  0 0 1 0 0.55  0 0 0 .78 0" result="tint"/>
      <feMerge><feMergeNode in="tint"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    <filter id="softShadow" x="-20%" y="-20%" width="140%" height="150%">
      <feGaussianBlur in="SourceAlpha" stdDeviation="8" result="shadow"/>
      <feOffset dy="10"/>
      <feComponentTransfer><feFuncA type="linear" slope=".32"/></feComponentTransfer>
      <feMerge><feMergeNode/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>

  <rect x="24" y="24" width="464" height="464" rx="112" fill="url(#tile)"/>
  <circle cx="256" cy="255" r="154" fill="#8177ff" opacity=".09"/>
  <circle cx="256" cy="255" r="119" fill="#51d8ef" opacity=".06"/>

  <!-- Diffused multicolour halo -->
  <g filter="url(#ambient)" opacity=".95">
    <path d="M118 176 Q118 151 145 151 H367 Q394 151 394 178 V334 Q394 361 367 361 H145 Q118 361 118 334 Z"
          fill="none" stroke="url(#envelope)" stroke-width="30" stroke-linejoin="round"/>
  </g>

  <!-- Original folded-envelope symbol -->
  <g filter="url(#softShadow)">
    <rect x="116" y="151" width="280" height="214" rx="34" fill="url(#envelope)"/>
    <path d="M133 183 Q133 169 148 169 H364 Q379 169 379 184 L256 282 Z"
          fill="#17243d" opacity=".19"/>
    <path d="M133 180 L256 278 L379 180" fill="none" stroke="url(#fold)"
          stroke-width="22" stroke-linecap="round" stroke-linejoin="round"/>
    <path d="M132 337 L226 260" fill="none" stroke="#e4faff" stroke-opacity=".82"
          stroke-width="17" stroke-linecap="round"/>
    <path d="M380 337 L286 260" fill="none" stroke="#ffe3ea" stroke-opacity=".86"
          stroke-width="17" stroke-linecap="round"/>
    <path d="M132 337 L226 260 L256 284 L286 260 L380 337"
          fill="none" stroke="url(#lower)" stroke-width="18"
          stroke-linecap="round" stroke-linejoin="round"/>
    <path d="M151 343 H361" stroke="#ffffff" stroke-opacity=".24" stroke-width="3" stroke-linecap="round"/>
  </g>

  <path d="M151 111 C184 91 220 82 256 82" fill="none" stroke="#8beaff"
        stroke-opacity=".55" stroke-width="3" stroke-linecap="round"/>
  <circle cx="382" cy="128" r="5" fill="#ffb5c4"/>
  <circle cx="401" cy="149" r="3" fill="#9ceeff"/>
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
