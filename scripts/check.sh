#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="${HOME}/.cargo/bin:${PATH}"

run_checks() {
    cd "${REPO_ROOT}"
    cargo fmt --all --check
    RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets
    cargo test --workspace
}

if pkg-config --exists gtk4 libadwaita-1 2>/dev/null; then
    run_checks
else
    if ! command -v flatpak >/dev/null 2>&1; then
        echo "error: GTK4/libadwaita-1 headers not found and flatpak is unavailable" >&2
        exit 1
    fi
    exec flatpak run --command=bash \
        --filesystem="${REPO_ROOT}" \
        --filesystem="${HOME}/.cargo" \
        --filesystem="${HOME}/.rustup" \
        org.gnome.Sdk//51 -c "
set -euo pipefail
export PATH=\"\${HOME}/.cargo/bin:\${PATH}\"
cd '${REPO_ROOT}'
cargo fmt --all --check
RUSTFLAGS='-D warnings' cargo clippy --workspace --all-targets
cargo test --workspace
"
fi
