#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="${HOME}/.cargo/bin:${PATH}"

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
