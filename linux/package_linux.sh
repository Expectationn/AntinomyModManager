#!/usr/bin/env bash
# Builds Linux release artifacts:
#   dist/AntinomyModManager-<version>-linux-x86_64.tar.gz
#   dist/AntinomyModManager-<version>-x86_64.AppImage
#   dist/SHA256SUMS-linux.txt
#
# Keeps GTK3, WebKit2GTK 4.1, EGL, and OpenSSL system-linked so the binary and
# AppImage stay compact and use the host distro's GPU/Wayland/WebKit stack.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

ARCH="${ARCH:-$(uname -m)}"
TARGET_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
DIST_DIR="${REPO_ROOT}/dist"
TARGET_DIR="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"

VERSION="$(python3 - <<'PY'
import json, subprocess
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"],
    text=True,
))
print(meta["packages"][0]["version"])
PY
)"

echo "Packaging Antinomy Mod Manager v${VERSION} for Linux (${ARCH}, ${TARGET_TRIPLE})..."

# Remap local build paths out of the release binary (matching build_installer.ps1).
SEP=$'\x1f'
CARGO_HOME_DIR="${CARGO_HOME:-${HOME}/.cargo}"
REMAP_FLAGS="--remap-path-prefix=${REPO_ROOT}=app${SEP}--remap-path-prefix=${HOME}=home${SEP}--remap-path-prefix=${CARGO_HOME_DIR}=cargo"
if [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
    export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS}${SEP}${REMAP_FLAGS}"
else
    export CARGO_ENCODED_RUSTFLAGS="${REMAP_FLAGS}"
fi

# Build release binary (use --locked if Cargo.lock is in sync, otherwise standard release).
if cargo build --release --locked; then
    :
else
    echo "Warning: cargo build --release --locked failed; retrying without --locked..." >&2
    cargo build --release
fi

BIN_PATH="${TARGET_DIR}/release/AntinomyModManager"
if [ ! -f "$BIN_PATH" ]; then
    echo "Error: expected release binary not found at ${BIN_PATH}" >&2
    exit 1
fi

if command -v strip >/dev/null 2>&1; then
    strip "$BIN_PATH" || true
fi

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "${REPO_ROOT}/linux/antinomy-mod-manager.desktop"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# Generate full THIRD_PARTY_LICENSES.md with all Linux Rust crate attributions
# matching the exact format produced by build_installer.ps1.
GENERATED_LICENSES="${WORK_DIR}/THIRD_PARTY_LICENSES.md"
python3 - "$REPO_ROOT" "$TARGET_TRIPLE" "$GENERATED_LICENSES" <<'PY'
import json
import os
import pathlib
import re
import subprocess
import sys
from collections import OrderedDict

repo = pathlib.Path(sys.argv[1])
target_triple = sys.argv[2]
out_path = pathlib.Path(sys.argv[3])

tree_out = subprocess.check_output(
    [
        "cargo", "tree",
        "--manifest-path", str(repo / "Cargo.toml"),
        "-e", "normal",
        "--target", target_triple,
        "--prefix", "none",
        "-f", "{p}",
    ],
    text=True,
)
used = set()
for line in tree_out.splitlines():
    m = re.match(r"^(\S+)\s+v(\S+)", line.strip())
    if m:
        used.add(f"{m.group(1)} {m.group(2)}")

meta_out = subprocess.check_output(
    [
        "cargo", "metadata",
        "--manifest-path", str(repo / "Cargo.toml"),
        "--format-version", "1",
        "--filter-platform", target_triple,
    ],
    text=True,
)
packages = json.loads(meta_out)["packages"]

seen_pkgs = set()
selected = []
for p in packages:
    key = f"{p['name']} {p['version']}"
    if p.get("source") and key in used and key not in seen_pkgs:
        seen_pkgs.add(key)
        selected.append(p)

selected.sort(key=lambda p: (p["name"].lower(), p["name"], p["version"]))

license_name_re = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)", re.IGNORECASE)
rows = []
texts: OrderedDict[str, list[str]] = OrderedDict()

for p in selected:
    lic = p.get("license") or ""
    src = p.get("repository") or ""
    rows.append(f"| {p['name']} {p['version']} | {lic} | {src} |")

    crate_dir = pathlib.Path(p["manifest_path"]).parent
    candidates = []
    if crate_dir.is_dir():
        for entry in sorted(crate_dir.iterdir(), key=lambda x: x.name):
            if entry.is_file() and license_name_re.match(entry.name):
                candidates.append(entry)
            elif entry.is_dir():
                for sub in sorted(entry.iterdir(), key=lambda x: x.name):
                    if sub.is_file() and license_name_re.match(sub.name):
                        candidates.append(sub)

    for lic_file in candidates:
        try:
            text = lic_file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        except OSError:
            continue
        if not text:
            continue
        texts.setdefault(text, []).append(f"{p['name']} {p['version']}")

base = (repo / "THIRD_PARTY_LICENSES.md").read_text(encoding="utf-8").replace("\r\n", "\n").rstrip()
parts = [
    base,
    "\n\n---\n\n## All Rust libraries\n\n| Library | License | Source |\n| :--- | :--- | :--- |\n",
    "\n".join(rows),
    "\n\nLibraries without a text of their own below use one of the standard licenses that others here come with.\n",
]

licenses_dir = repo / "licenses"
if licenses_dir.is_dir():
    for lic_file in sorted((f for f in licenses_dir.iterdir() if f.is_file()), key=lambda f: f.name):
        body = lic_file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        parts.append(f"\n---\n\n{lic_file.stem}:\n\n```text\n{body}\n```\n")

for text, owners in texts.items():
    unique_owners = list(dict.fromkeys(owners))
    parts.append(f"\n---\n\nFor {', '.join(unique_owners)}:\n\n```text\n{text}\n```\n")

out_path.write_text("".join(parts), encoding="utf-8", newline="\n")
print(f"Generated THIRD_PARTY_LICENSES.md ({len(rows)} Rust libraries)")
PY

mkdir -p "$DIST_DIR"

# 1. Build .tar.gz archive
TAR_NAME="AntinomyModManager-${VERSION}-linux-${ARCH}"
TAR_STAGE="${WORK_DIR}/tar/${TAR_NAME}"
mkdir -p "$TAR_STAGE"

install -m 755 "$BIN_PATH" "${TAR_STAGE}/AntinomyModManager"
install -m 644 "${REPO_ROOT}/LICENSE" "${TAR_STAGE}/LICENSE.txt"
install -m 644 "$GENERATED_LICENSES" "${TAR_STAGE}/THIRD_PARTY_LICENSES.md"
install -m 644 "${REPO_ROOT}/linux/antinomy-mod-manager.desktop" "${TAR_STAGE}/antinomy-mod-manager.desktop"
install -m 644 "${REPO_ROOT}/ui/icons/app.png" "${TAR_STAGE}/antinomy-mod-manager.png"
install -m 755 "${REPO_ROOT}/linux/install.sh" "${TAR_STAGE}/install.sh"
install -m 755 "${REPO_ROOT}/linux/uninstall.sh" "${TAR_STAGE}/uninstall.sh"

TAR_OUT="${DIST_DIR}/${TAR_NAME}.tar.gz"
tar -C "${WORK_DIR}/tar" -czf "$TAR_OUT" "$TAR_NAME"

# 2. Build AppImage
APPDIR="${WORK_DIR}/AntinomyModManager.AppDir"
mkdir -p \
    "${APPDIR}/usr/bin" \
    "${APPDIR}/usr/share/applications" \
    "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
    "${APPDIR}/usr/share/doc/antinomy-mod-manager"

install -m 755 "$BIN_PATH" "${APPDIR}/usr/bin/AntinomyModManager"
install -m 644 "${REPO_ROOT}/LICENSE" "${APPDIR}/usr/share/doc/antinomy-mod-manager/LICENSE.txt"
install -m 644 "$GENERATED_LICENSES" "${APPDIR}/usr/share/doc/antinomy-mod-manager/THIRD_PARTY_LICENSES.md"
install -m 644 "${REPO_ROOT}/linux/antinomy-mod-manager.desktop" "${APPDIR}/antinomy-mod-manager.desktop"
install -m 644 "${REPO_ROOT}/linux/antinomy-mod-manager.desktop" "${APPDIR}/usr/share/applications/antinomy-mod-manager.desktop"
install -m 644 "${REPO_ROOT}/ui/icons/app.png" "${APPDIR}/antinomy-mod-manager.png"
install -m 644 "${REPO_ROOT}/ui/icons/app.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/antinomy-mod-manager.png"
ln -sfn "antinomy-mod-manager.png" "${APPDIR}/.DirIcon"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(dirname "$(readlink -f "${0}")")"
exec "${HERE}/usr/bin/AntinomyModManager" "$@"
EOF
chmod 755 "${APPDIR}/AppRun"

APPIMAGETOOL_BIN="${APPIMAGETOOL:-}"
if [ -z "$APPIMAGETOOL_BIN" ]; then
    if command -v appimagetool >/dev/null 2>&1; then
        APPIMAGETOOL_BIN="$(command -v appimagetool)"
    else
        CACHE_DIR="${XDG_CACHE_HOME:-${HOME}/.cache}/antinomy-build"
        mkdir -p "$CACHE_DIR"
        APPIMAGETOOL_BIN="${CACHE_DIR}/appimagetool-${ARCH}.AppImage"
        if [ ! -x "$APPIMAGETOOL_BIN" ]; then
            echo "Downloading appimagetool-${ARCH}.AppImage..."
            curl -fSL --retry 3 --retry-delay 2 \
                "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage" \
                -o "${APPIMAGETOOL_BIN}.tmp"
            chmod 755 "${APPIMAGETOOL_BIN}.tmp"
            mv "${APPIMAGETOOL_BIN}.tmp" "$APPIMAGETOOL_BIN"
        fi
    fi
fi

APPIMAGE_NAME="AntinomyModManager-${VERSION}-${ARCH}.AppImage"
APPIMAGE_OUT="${DIST_DIR}/${APPIMAGE_NAME}"
rm -f "$APPIMAGE_OUT"

ARCH="$ARCH" APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL_BIN" --no-appstream "$APPDIR" "$APPIMAGE_OUT"
chmod 755 "$APPIMAGE_OUT"

# 3. Generate SHA-256 checksums
(
    cd "$DIST_DIR"
    sha256sum "${TAR_NAME}.tar.gz" "${APPIMAGE_NAME}" > SHA256SUMS-linux.txt
)

echo ""
echo "Built Linux release artifacts:"
ls -lh "$TAR_OUT" "$APPIMAGE_OUT" "${DIST_DIR}/SHA256SUMS-linux.txt"
echo ""
cat "${DIST_DIR}/SHA256SUMS-linux.txt"
