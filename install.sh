#!/usr/bin/env bash
# Gmail Native - installer for Linux and macOS (x86_64 and arm64).
#
# Downloads the latest release archive for this machine, verifies its SHA-256 checksum and
# installs the binary to ~/.local/bin. It also sets up the menu entry, icon and the
# notifier's login entry (the notifier is the same binary, run with --background).
# No sudo, nothing outside your home directory is touched.
#
# Note: the checksum is published next to the archive, so it protects against corrupted or
# truncated downloads. It cannot protect against a compromised GitHub account; if that matters
# to you, build from source (see README.md).
set -euo pipefail

REPO="shlok2721-web/gmail-native"
APP_ID="io.github.gmailnative.GmailNative"
BIN_NAME="gmail-native"
BIN_DIR="${HOME}/.local/bin"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"

os="$(uname -s)"
arch="$(uname -m)"
case "${os}/${arch}" in
  Linux/x86_64)           target="linux-x86_64" ;;
  Linux/aarch64|Linux/arm64) target="linux-aarch64" ;;
  Darwin/arm64)           target="macos-arm64" ;;
  Darwin/x86_64)          target="macos-x86_64" ;;
  *)
    echo "Unsupported platform: ${os}/${arch}." >&2
    echo "On Windows use install.ps1; otherwise build from source (see README.md)." >&2
    exit 1
    ;;
esac

for tool in curl tar; do
  command -v "${tool}" >/dev/null 2>&1 || { echo "Missing required tool: ${tool}" >&2; exit 1; }
done
if command -v sha256sum >/dev/null 2>&1; then
  sha_check() { sha256sum -c "$1"; }
elif command -v shasum >/dev/null 2>&1; then
  sha_check() { shasum -a 256 -c "$1"; }
else
  echo "Missing required tool: sha256sum or shasum" >&2
  exit 1
fi

archive="${BIN_NAME}-${target}.tar.gz"
base="https://github.com/${REPO}/releases/latest/download"
tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT

echo "==> Downloading ${archive}..."
curl --proto '=https' --tlsv1.2 -fsSL "${base}/${archive}" -o "${tmp}/${archive}"
curl --proto '=https' --tlsv1.2 -fsSL "${base}/${archive}.sha256" -o "${tmp}/${archive}.sha256"

echo "==> Verifying checksum..."
(cd "${tmp}" && sha_check "${archive}.sha256")

echo "==> Installing..."
tar -xzf "${tmp}/${archive}" -C "${tmp}"
src="${tmp}/${BIN_NAME}-${target}"
mkdir -p "${BIN_DIR}"
install -m 0755 "${src}/${BIN_NAME}" "${BIN_DIR}/${BIN_NAME}"

if [ "${os}" = "Linux" ]; then
  icon_dir="${DATA_HOME}/icons/hicolor/scalable/apps"
  apps_dir="${DATA_HOME}/applications"
  mkdir -p "${icon_dir}" "${apps_dir}"
  if [ -f "${src}/data/icons/hicolor/scalable/apps/${APP_ID}.svg" ]; then
    install -m 0644 "${src}/data/icons/hicolor/scalable/apps/${APP_ID}.svg" "${icon_dir}/${APP_ID}.svg"
  fi
  # The menu entry points at the absolute install path so it works even when ~/.local/bin is
  # not on the desktop session's PATH.
  sed "s|^Exec=.*|Exec=${BIN_DIR}/${BIN_NAME}|" \
    "${src}/data/desktop/${APP_ID}.desktop" > "${apps_dir}/${APP_ID}.desktop"
  command -v update-desktop-database >/dev/null 2>&1 \
    && update-desktop-database "${apps_dir}" >/dev/null 2>&1 || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 \
    && gtk-update-icon-cache -f -t "${DATA_HOME}/icons/hicolor" >/dev/null 2>&1 || true

  if ! command -v secret-tool >/dev/null 2>&1 && ! command -v gnome-keyring-daemon >/dev/null 2>&1; then
    echo "==> Heads-up: Gmail Native stores its sign-in token in a Secret Service keyring."
    echo "    If none is running, install one (gnome-keyring, KWallet or KeePassXC)."
  fi
fi

# Let the app register itself without opening a window: the menu entry and icon (macOS gets an
# app in ~/Applications) plus the notifier's login entry, so new-mail notifications start
# at every login. The notifier is this same binary run with --background.
"${BIN_DIR}/${BIN_NAME}" --register >/dev/null 2>&1 || true

case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *) echo "==> Add '${BIN_DIR}' to your PATH to run '${BIN_NAME}' from a terminal." ;;
esac
echo "==> Done. Run: ${BIN_DIR}/${BIN_NAME}"
