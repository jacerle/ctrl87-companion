#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

"${SCRIPT_DIR}/cargo.sh" fmt --all --check
RUSTFLAGS="-D warnings" "${SCRIPT_DIR}/cargo.sh" clippy --workspace --all-targets
"${SCRIPT_DIR}/cargo.sh" test --workspace

if command -v appstreamcli >/dev/null 2>&1; then
    appstreamcli validate --no-net "${SCRIPT_DIR}/../crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Flasher.metainfo.xml"
fi
