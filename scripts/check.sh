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

# Validate GNOME Shell Quick Settings extension artifacts (if present).
_ext_dir="${REPO_ROOT}/gnome-extension/ctrl87-spectrum@jacerle.github.io"
if [[ -d "${_ext_dir}" ]]; then
    bash -n "${REPO_ROOT}/gnome-extension/install.sh"
    python3 -m json.tool "${_ext_dir}/metadata.json" >/dev/null
    if [[ -e "${_ext_dir}/schemas/gschemas.compiled" ]]; then
        echo "error: remove generated ${_ext_dir}/schemas/gschemas.compiled from the source tree" >&2
        exit 1
    fi
    if command -v glib-compile-schemas >/dev/null 2>&1; then
        glib-compile-schemas --strict --dry-run "${_ext_dir}/schemas"
    fi
    if command -v node >/dev/null 2>&1; then
        for _js in "${_ext_dir}"/*.js; do
            node --check "${_js}"
        done
    fi
    python3 - "${_ext_dir}" <<'PY'
import ast, pathlib, re, sys, xml.etree.ElementTree as ET

ext = pathlib.Path(sys.argv[1])
def js_ids(name: str) -> list[str]:
    text = (ext / name).read_text()
    m = re.search(r"const STYLES\s*=\s*\[(.*?)\];", text, re.S)
    assert m, f"STYLES array not found in {name}"
    return re.findall(r"id:\s*'([^']+)'", m.group(1))

ext_ids = js_ids("extension.js")
prefs_ids = js_ids("prefs.js")
tree = ET.parse(ext / "schemas/org.gnome.shell.extensions.ctrl87-spectrum.gschema.xml")
key = tree.find(".//key[@name='visible-styles']/default")
assert key is not None and key.text, "visible-styles default missing in gschema.xml"
schema_ids = ast.literal_eval(key.text.strip())
if not (ext_ids == prefs_ids == schema_ids):
    sys.exit(f"GNOME extension style mismatch: extension={ext_ids}, prefs={prefs_ids}, schema={schema_ids}")
PY
fi

# Verify workspace version, top AppStream <release>, and top CHANGELOG.md heading stay in sync.
_pkg_ver="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n1)"
_meta_ver="$(sed -n 's/.*<release version="\([^"]*\)".*/\1/p' "${REPO_ROOT}/crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Flasher.metainfo.xml" | head -n1)"
_log_ver="$(sed -n 's/^## \[v\([^]]*\)\].*/\1/p' "${REPO_ROOT}/CHANGELOG.md" | head -n1)"
if [[ -z "${_pkg_ver}" || "${_pkg_ver}" != "${_meta_ver}" || "${_pkg_ver}" != "${_log_ver}" ]]; then
    echo "error: version mismatch: Cargo.toml=${_pkg_ver}, metainfo.xml=${_meta_ver}, CHANGELOG.md=${_log_ver}" >&2
    exit 1
fi
