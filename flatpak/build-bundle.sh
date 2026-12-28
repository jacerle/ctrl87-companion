#!/usr/bin/env bash
# Build a single-file .flatpak bundle of Ctrl87 Companion (offline inside flatpak-builder via `cargo vendor`).
#
# Usage:
#   ./flatpak/build-bundle.sh [--install | output.flatpak]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INSTALL=0
if [[ "${1:-}" == "--install" ]]; then
    INSTALL=1
    OUT=""
else
    OUT="${1:-$ROOT/ctrl87-companion.flatpak}"
fi
APP_ID="io.github.jacerle.Ctrl87Companion"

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

if [[ "$INSTALL" -eq 1 ]]; then
    echo "==> Building and installing Flatpak (--user)…"
    flatpak-builder --user --install --force-clean --disable-rofiles-fuse flatpak-build flatpak/io.github.jacerle.Ctrl87Companion.yml
else
    echo "==> Building Flatpak with flatpak-builder…"
    flatpak-builder --user --force-clean --disable-rofiles-fuse --repo=flatpak-repo flatpak-build flatpak/io.github.jacerle.Ctrl87Companion.yml

    echo "==> Creating single-file bundle: $OUT"
    flatpak build-bundle flatpak-repo "$OUT" "$APP_ID"
    sha256sum "$OUT"
fi
