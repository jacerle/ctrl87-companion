#!/usr/bin/env bash
set -euo pipefail

# Render Ctrl87 Flasher offscreen in light and dark mode and validate GTK CSS.
# Usage: ./scripts/screenshot.sh [output_dir]

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-${REPO_ROOT}/target/screenshots}"
mkdir -p "${OUT_DIR}"

"${REPO_ROOT}/scripts/cargo.sh" build -p ctrl87-gtk
BIN="${REPO_ROOT}/target/debug/ctrl87-flasher"

if pkg-config --exists gtk4 libadwaita-1 2>/dev/null; then
    exec xvfb-run -a -s "-screen 0 1280x900x24" \
        env GDK_BACKEND=x11 GSK_RENDERER=cairo CTRL87_SCREENSHOT_DIR="${OUT_DIR}" \
        "${BIN}"
fi

if ! command -v flatpak >/dev/null 2>&1; then
    echo "error: GTK4/libadwaita-1 not found on host and flatpak is unavailable" >&2
    exit 1
fi

exec xvfb-run -a -s "-screen 0 1280x900x24" \
    flatpak run --command="${BIN}" \
    --share=ipc \
    --socket=x11 \
    --filesystem="${REPO_ROOT}" \
    --filesystem="${OUT_DIR}" \
    --env=GDK_BACKEND=x11 \
    --env=GSK_RENDERER=cairo \
    --env=CTRL87_SCREENSHOT_DIR="${OUT_DIR}" \
    ${CTRL87_SCREENSHOT_PAGE:+--env="CTRL87_SCREENSHOT_PAGE=${CTRL87_SCREENSHOT_PAGE}"} \
    org.gnome.Sdk//51
