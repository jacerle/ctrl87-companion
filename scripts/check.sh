#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

REPO_ROOT="${SCRIPT_DIR}/.."

if grep -Eq '^[[:space:]]*(use|extern crate)[[:space:]]+(gtk4|libadwaita|adw)\b' "${REPO_ROOT}/crates/ctrl87-gtk/src/logic.rs"; then
    echo "error: crates/ctrl87-gtk/src/logic.rs must stay headless (no gtk4/libadwaita imports)" >&2
    exit 1
fi

"${SCRIPT_DIR}/cargo.sh" fmt --all --check
RUSTFLAGS="-D warnings" "${SCRIPT_DIR}/cargo.sh" clippy --locked --workspace --all-targets
"${SCRIPT_DIR}/cargo.sh" test --locked --workspace

if command -v appstreamcli >/dev/null 2>&1; then
    appstreamcli validate --no-net "${REPO_ROOT}/crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Flasher.metainfo.xml"
fi
