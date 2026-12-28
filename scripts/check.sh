#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

REPO_ROOT="${SCRIPT_DIR}/.."

bash -n "${SCRIPT_DIR}/cargo.sh" "${SCRIPT_DIR}/screenshot.sh"

if grep -Eq '^[[:space:]]*(use|extern crate)[[:space:]]+(gtk4|libadwaita|adw)\b' "${REPO_ROOT}/crates/ctrl87-gtk/src/logic.rs"; then
    echo "error: crates/ctrl87-gtk/src/logic.rs must stay headless (no gtk4/libadwaita imports)" >&2
    exit 1
fi

"${SCRIPT_DIR}/cargo.sh" fmt --all --check
RUSTFLAGS="-D warnings" "${SCRIPT_DIR}/cargo.sh" clippy --locked --workspace --all-targets
"${SCRIPT_DIR}/cargo.sh" test --locked --workspace

if command -v appstreamcli >/dev/null 2>&1; then
    appstreamcli validate --no-net "${REPO_ROOT}/crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Companion.metainfo.xml"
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

# Validate Android companion app script, protocol parity, and HID-keyboard UI guards.
# Full Gradle test+lint auto-runs when android/ has uncommitted changes (override with CTRL87_CHECK_ANDROID=1|0).
if [[ -d "${REPO_ROOT}/android" ]]; then
    bash -n "${REPO_ROOT}/scripts/android-gradle.sh"
    python3 - "${REPO_ROOT}" <<'PY'
import pathlib, re, sys, xml.etree.ElementTree as ET

root = pathlib.Path(sys.argv[1])
rust = (root / "crates/ctrl87-core/src/spectrum.rs").read_text()
kt = (root / "android/app/src/main/java/io/github/jacerle/ctrl87/protocol/SpectrumPacket.kt").read_text()

rust_ids = dict(re.findall(r"Self::(\w+)\s*=>\s*\"([a-z]+)\"", rust))
kt_entries = re.findall(r"id\s*=\s*(\d+),\s*cliId\s*=\s*\"([a-z]+)\"", kt)
if len(kt_entries) != 7:
    sys.exit(f"Android SpectrumStyle count mismatch: expected 7 canonical styles, found {len(kt_entries)}")
expected_cli = [rust_ids[k] for k in ("Vu", "Mirror", "Fire", "Scope", "Tunnel", "Rain", "Rooster")]
actual_cli = [cli for _, cli in kt_entries]
if actual_cli != expected_cli:
    sys.exit(f"Android SpectrumStyle cliId mismatch: rust={expected_cli}, android={actual_cli}")

rust_cfg = (root / "crates/ctrl87-core/src/config.rs").read_text()
kt_cfg = (root / "android/app/src/main/java/io/github/jacerle/ctrl87/protocol/ConfigParser.kt").read_text()
m_rust = re.search(r'strip_prefix\("feat:"\)(.*?)features = Some\(f\);', rust_cfg, re.S)
m_kt = re.search(r'startsWith\("feat:"(.*?)features = FirmwareFeatures\((.*?)\)', kt_cfg, re.S)
assert m_rust and m_kt, "feat: parser block not found in config.rs or ConfigParser.kt"
rust_feats = sorted(set(re.findall(r'"([a-z]+)"\s*=>\s*f\.\w+\s*=\s*true', m_rust.group(1))))
kt_feats = sorted(set(re.findall(r'\w+\s*=\s*"([a-z]+)"\s+in\s+tokens', m_kt.group(2))))
if not rust_feats or rust_feats != kt_feats:
    sys.exit(f"FirmwareFeatures feat: mismatch: rust={rust_feats}, android={kt_feats}")

ns = "{http://schemas.android.com/apk/res/android}"
manifest = ET.parse(root / "android/app/src/main/AndroidManifest.xml")
main_act = next(
    (el for el in manifest.findall(".//activity") if el.get(f"{ns}name") == ".MainActivity"),
    None,
)
if main_act is None:
    sys.exit("AndroidManifest.xml missing .MainActivity")
cfg = set((main_act.get(f"{ns}configChanges") or "").split("|"))
missing = {"keyboard", "keyboardHidden"} - cfg
if missing:
    sys.exit(f"AndroidManifest.xml .MainActivity android:configChanges missing {sorted(missing)} (recreates Activity on BT HID connect)")

for kt_file in sorted((root / "android/app/src/main").rglob("*.kt")):
    code = re.sub(r"/\*.*?\*/", "", kt_file.read_text(), flags=re.S)
    code = re.sub(r"//.*", "", code)
    if re.search(r"\bExposedDropdownMenuBox\b", code):
        rel = kt_file.relative_to(root)
        sys.exit(f"{rel}: use SelectorField instead of ExposedDropdownMenuBox (breaks with connected Bluetooth HID keyboards)")
PY
    _run_android="${CTRL87_CHECK_ANDROID:-auto}"
    if [[ "${_run_android}" == "auto" ]]; then
        if command -v git >/dev/null 2>&1 && [[ -n "$(git -C "${REPO_ROOT}" status --porcelain -- android 2>/dev/null)" ]]; then
            _run_android="1"
        else
            _run_android="0"
        fi
    fi
    if [[ "${_run_android}" == "1" ]]; then
        "${SCRIPT_DIR}/android-gradle.sh" testDebugUnitTest lintDebug
    fi
fi

# Verify workspace version, top AppStream <release>, and top CHANGELOG.md heading stay in sync.
_pkg_ver="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n1)"
_meta_ver="$(sed -n 's/.*<release version="\([^"]*\)".*/\1/p' "${REPO_ROOT}/crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Companion.metainfo.xml" | head -n1)"
_log_ver="$(sed -n 's/^## \[v\([^]]*\)\].*/\1/p' "${REPO_ROOT}/CHANGELOG.md" | head -n1)"
if [[ -z "${_pkg_ver}" || "${_pkg_ver}" != "${_meta_ver}" || "${_pkg_ver}" != "${_log_ver}" ]]; then
    echo "error: version mismatch: Cargo.toml=${_pkg_ver}, metainfo.xml=${_meta_ver}, CHANGELOG.md=${_log_ver}" >&2
    exit 1
fi
