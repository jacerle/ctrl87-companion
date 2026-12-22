#!/usr/bin/env bash
# Build `ctrl87` (release) into ~/.local/bin and install the CTRL87 Audio Spectrum
# GNOME Shell Quick Settings extension into ~/.local/share/gnome-shell/extensions/.
# Safe for immutable distros (Fedora Silverblue): touches only $HOME.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UUID="ctrl87-spectrum@jacerle.github.io"
EXT_SRC="$ROOT/gnome-extension/$UUID"
EXT_DST="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"
BIN_DST="$HOME/.local/bin/ctrl87"

echo "==> Building ctrl87 CLI (release)..."
(cd "$ROOT" && ./scripts/cargo.sh build --release -p ctrl87-cli)

mkdir -p "$(dirname "$BIN_DST")"
install -m 0755 "$ROOT/target/release/ctrl87" "$BIN_DST"
echo "==> Installed $BIN_DST"

mkdir -p "$(dirname "$EXT_DST")"
rm -rf "$EXT_DST"
cp -r "$EXT_SRC" "$EXT_DST"
echo "==> Compiling GSettings schema..."
glib-compile-schemas "$EXT_DST/schemas"
echo "==> Installed extension to $EXT_DST"

if command -v gnome-extensions >/dev/null 2>&1; then
    if gnome-extensions enable "$UUID" 2>/dev/null; then
        echo "==> Enabled $UUID"
    else
        echo "==> Note: log out and back in once so GNOME Shell discovers $UUID, then run:"
        echo "    gnome-extensions enable $UUID"
    fi
else
    echo "==> Done. Log out and back in, then enable '$UUID' in GNOME Extensions."
fi
