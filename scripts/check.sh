#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

"${SCRIPT_DIR}/cargo.sh" fmt --all --check
RUSTFLAGS="-D warnings" "${SCRIPT_DIR}/cargo.sh" clippy --workspace --all-targets
"${SCRIPT_DIR}/cargo.sh" test --workspace
