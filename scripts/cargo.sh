#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="${HOME}/.cargo/bin:${PATH}"

if pkg-config --exists gtk4 libadwaita-1 2>/dev/null; then
    cd "${REPO_ROOT}"
    exec cargo "$@"
fi

if ! command -v flatpak >/dev/null 2>&1; then
    echo "error: GTK4/libadwaita-1 headers not found and flatpak is unavailable" >&2
    exit 1
fi

exec flatpak run --command=bash \
    --filesystem="${REPO_ROOT}" \
    --filesystem="${HOME}/.cargo" \
    --filesystem="${HOME}/.rustup" \
    org.gnome.Sdk//51 -c '
set -euo pipefail
export PATH="${HOME}/.cargo/bin:${PATH}"
cd "$1"
shift
exec cargo "$@"
' -- "${REPO_ROOT}" "$@"
