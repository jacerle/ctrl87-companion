#!/usr/bin/env bash
set -euo pipefail

# Render Ctrl87 Companion offscreen in light and dark mode and validate GTK CSS.
# Usage:
#   ./scripts/screenshot.sh                             # capture CTRL87_SCREENSHOT_PAGE or configuration
#   ./scripts/screenshot.sh --all [--out <dir>]         # capture configuration, flash, assets
#   ./scripts/screenshot.sh <page...> [--out <dir>]     # capture one or more named pages
#   ./scripts/screenshot.sh <output_dir>                # backwards-compatible output dir argument

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${REPO_ROOT}/target/screenshots"
PAGES=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --all)
            PAGES=(configuration flash assets)
            shift
            ;;
        --out|-o)
            [[ $# -ge 2 ]] || { echo "error: $1 requires an output directory" >&2; exit 2; }
            OUT_DIR="$2"
            shift 2
            ;;
        configuration|flash|assets)
            PAGES+=("$1")
            shift
            ;;
        *)
            OUT_DIR="$1"
            shift
            ;;
    esac
done

if [[ ${#PAGES[@]} -eq 0 ]]; then
    PAGES=("${CTRL87_SCREENSHOT_PAGE:-configuration}")
fi

mkdir -p "${OUT_DIR}"

if [[ -z "${CI:-}" && -z "${CARGO_TARGET_DIR:-}" && "${CTRL87_TMPFS_TARGET:-1}" != "0" ]] &&
   [[ "$(df -T /tmp 2>/dev/null | awk 'NR==2 { print $2 }')" == "tmpfs" ]]; then
    export CARGO_TARGET_DIR="/tmp/ctrl87-companion-target-${UID}"
fi
TARGET_DIR="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"

"${REPO_ROOT}/scripts/cargo.sh" build -p ctrl87-gtk
BIN="${TARGET_DIR}/debug/ctrl87-companion"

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
        --filesystem="${TARGET_DIR}" \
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
