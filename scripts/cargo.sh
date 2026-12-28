#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="${HOME}/.cargo/bin:${PATH}"

# Locally, when /tmp is a tmpfs and CI is unset, route Cargo's target directory to RAM
# to avoid SSD wear (set CTRL87_TMPFS_TARGET=0 or an explicit CARGO_TARGET_DIR to override).
if [[ -z "${CI:-}" && -z "${CARGO_TARGET_DIR:-}" && "${CTRL87_TMPFS_TARGET:-1}" != "0" ]] &&
   [[ "$(df -T /tmp 2>/dev/null | awk 'NR==2 { print $2 }')" == "tmpfs" ]]; then
    export CARGO_TARGET_DIR="/tmp/ctrl87-companion-target-${UID}"
    mkdir -p "${CARGO_TARGET_DIR}"
fi

# If rust-toolchain.toml pins X.Y.0 but only X.Y is installed locally (offline sandbox), select X.Y automatically.
if [[ -z "${RUSTUP_TOOLCHAIN:-}" && -f "${REPO_ROOT}/rust-toolchain.toml" ]]; then
    _pin="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "${REPO_ROOT}/rust-toolchain.toml" | head -n1)"
    if [[ -n "${_pin}" ]] && ! ls "${HOME}/.rustup/toolchains/${_pin}-"* >/dev/null 2>&1; then
        _mm="${_pin%.*}"
        if ls "${HOME}/.rustup/toolchains/${_mm}-"* >/dev/null 2>&1; then
            export RUSTUP_TOOLCHAIN="${_mm}"
        fi
    fi
fi

if pkg-config --exists gtk4 libadwaita-1 2>/dev/null; then
    cd "${REPO_ROOT}"
    exec cargo "$@"
fi

if ! command -v flatpak >/dev/null 2>&1; then
    echo "error: GTK4/libadwaita-1 headers not found and flatpak is unavailable" >&2
    exit 1
fi

FLATPAK_ARGS=(
    --filesystem="${REPO_ROOT}"
    --filesystem="${HOME}/.cargo"
    --filesystem="${HOME}/.rustup"
)
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
    mkdir -p "${CARGO_TARGET_DIR}"
    FLATPAK_ARGS+=(
        --filesystem="${CARGO_TARGET_DIR}"
        --env="CARGO_TARGET_DIR=${CARGO_TARGET_DIR}"
    )
fi

exec flatpak run --command=bash \
    "${FLATPAK_ARGS[@]}" \
    org.gnome.Sdk//51 -c '
set -euo pipefail
export PATH="${HOME}/.cargo/bin:${PATH}"
cd "$1"
shift
exec cargo "$@"
' -- "${REPO_ROOT}" "$@"
