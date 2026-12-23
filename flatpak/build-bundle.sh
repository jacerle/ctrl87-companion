#!/usr/bin/env bash
# Build a single-file .flatpak bundle of Ctrl87 Flasher (offline inside flatpak-builder via `cargo vendor`).
#
# Usage:
#   ./flatpak/build-bundle.sh [output.flatpak]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/ctrl87-flasher.flatpak}"
APP_ID="io.github.jacerle.Ctrl87Flasher"

cd "$ROOT"

cleanup() {
    rm -rf "$ROOT/vendor" "$ROOT/flatpak-build" "$ROOT/flatpak-repo" "$ROOT/.flatpak-builder"
}
trap cleanup EXIT

echo "==> Vendoring crates (locked)…"
if command -v cargo >/dev/null 2>&1; then
    cargo vendor --locked vendor >/dev/null
elif [ -x "$HOME/.cargo/bin/cargo" ]; then
    "$HOME/.cargo/bin/cargo" vendor --locked vendor >/dev/null
else
    flatpak run --filesystem="$ROOT" --share=network --command=sh org.gnome.Sdk//51 -c \
        "export PATH=/usr/lib/sdk/rust-stable/bin:\$PATH; cd '$ROOT' && cargo vendor --locked vendor >/dev/null"
fi

echo "==> Building Flatpak with flatpak-builder…"
flatpak-builder --user --force-clean --disable-rofiles-fuse --repo=flatpak-repo flatpak-build flatpak/io.github.jacerle.Ctrl87Flasher.yml

echo "==> Creating single-file bundle: $OUT"
flatpak build-bundle flatpak-repo "$OUT" "$APP_ID"
sha256sum "$OUT"
