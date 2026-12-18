#!/usr/bin/env bash
set -euo pipefail

# Render Ctrl87 Flasher offscreen in light and dark mode and validate GTK CSS.
# Usage:
#   ./scripts/screenshot.sh                       # capture CTRL87_SCREENSHOT_PAGE or keyboard
#   ./scripts/screenshot.sh --all [output_dir]    # capture keyboard, flash, configuration, assets
#   ./scripts/screenshot.sh <page> [output_dir]   # capture one named page
#   ./scripts/screenshot.sh <output_dir>          # backwards-compatible output dir argument

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${REPO_ROOT}/target/screenshots"
PAGES=()

case "${1:-}" in
    "")
        PAGES=("${CTRL87_SCREENSHOT_PAGE:-keyboard}")
        ;;
    --all)
        PAGES=(keyboard flash configuration assets)
        if [[ -n "${2:-}" ]]; then
            OUT_DIR="$2"
        fi
        ;;
    keyboard|flash|configuration|assets)
        PAGES=("$1")
        if [[ -n "${2:-}" ]]; then
            OUT_DIR="$2"
        fi
        ;;
    *)
        OUT_DIR="$1"
        PAGES=("${CTRL87_SCREENSHOT_PAGE:-keyboard}")
        ;;
esac

mkdir -p "${OUT_DIR}"

"${REPO_ROOT}/scripts/cargo.sh" build -p ctrl87-gtk
BIN="${REPO_ROOT}/target/debug/ctrl87-flasher"

capture_page() {
    local page="$1"
    if pkg-config --exists gtk4 libadwaita-1 2>/dev/null; then
        xvfb-run -a -s "-screen 0 1280x900x24" \
            env GDK_BACKEND=x11 GSK_RENDERER=cairo \
            CTRL87_SCREENSHOT_DIR="${OUT_DIR}" \
            CTRL87_SCREENSHOT_PAGE="${page}" \
            "${BIN}"
        return
    fi

    if ! command -v flatpak >/dev/null 2>&1; then
        echo "error: GTK4/libadwaita-1 not found on host and flatpak is unavailable" >&2
        exit 1
    fi

    xvfb-run -a -s "-screen 0 1280x900x24" \
        flatpak run --command="${BIN}" \
        --share=ipc \
        --socket=x11 \
        --filesystem="${REPO_ROOT}" \
        --filesystem="${OUT_DIR}" \
        --env=GDK_BACKEND=x11 \
        --env=GSK_RENDERER=cairo \
        --env=CTRL87_SCREENSHOT_DIR="${OUT_DIR}" \
        --env=CTRL87_SCREENSHOT_PAGE="${page}" \
        org.gnome.Sdk//51
}

for page in "${PAGES[@]}"; do
    capture_page "${page}"
done
