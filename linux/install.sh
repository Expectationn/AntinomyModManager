#!/usr/bin/env bash
# User-local installer for Antinomy Mod Manager on Linux (no sudo required).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${DATA_HOME}/antinomy-mod-manager"
ICON_DIR="${DATA_HOME}/icons/hicolor/256x256/apps"
DESKTOP_DIR="${DATA_HOME}/applications"
USER_DATA_DIR="${DATA_HOME}/AntinomyModManager"

BIN_SRC="${SCRIPT_DIR}/AntinomyModManager"
DESKTOP_SRC="${SCRIPT_DIR}/antinomy-mod-manager.desktop"
ICON_SRC="${SCRIPT_DIR}/antinomy-mod-manager.png"

for required in "$BIN_SRC" "$DESKTOP_SRC" "$ICON_SRC"; do
    if [ ! -f "$required" ]; then
        echo "Error: missing required file: $required" >&2
        echo "Run install.sh from the extracted Antinomy Mod Manager release folder." >&2
        exit 1
    fi
done

mkdir -p "$APP_DIR" "$BIN_DIR" "$ICON_DIR" "$DESKTOP_DIR"

install -m 755 "$BIN_SRC" "$APP_DIR/AntinomyModManager"

if [ -f "${SCRIPT_DIR}/LICENSE.txt" ]; then
    install -m 644 "${SCRIPT_DIR}/LICENSE.txt" "$APP_DIR/LICENSE.txt"
elif [ -f "${SCRIPT_DIR}/../LICENSE" ]; then
    install -m 644 "${SCRIPT_DIR}/../LICENSE" "$APP_DIR/LICENSE.txt"
fi

if [ -f "${SCRIPT_DIR}/THIRD_PARTY_LICENSES.md" ]; then
    install -m 644 "${SCRIPT_DIR}/THIRD_PARTY_LICENSES.md" "$APP_DIR/THIRD_PARTY_LICENSES.md"
fi

if [ -f "${SCRIPT_DIR}/uninstall.sh" ]; then
    install -m 755 "${SCRIPT_DIR}/uninstall.sh" "$APP_DIR/uninstall.sh"
fi

ln -sfn "$APP_DIR/AntinomyModManager" "$BIN_DIR/AntinomyModManager"
install -m 644 "$ICON_SRC" "$ICON_DIR/antinomy-mod-manager.png"

# Point Exec= to the exact installed binary path (quoting only if required by XDG spec).
EXEC_PATH="${APP_DIR}/AntinomyModManager"
case "$EXEC_PATH" in
    *[[:space:]\"\'\\\`\$\;\&\|\<\>\(\)\*\?\#\~]*)
        ESCAPED_EXEC="${EXEC_PATH//\\/\\\\}"
        ESCAPED_EXEC="${ESCAPED_EXEC//\"/\\\"}"
        ESCAPED_EXEC="${ESCAPED_EXEC//\$/\\\$}"
        ESCAPED_EXEC="${ESCAPED_EXEC//\`/\\\`}"
        EXEC_LINE="Exec=\"${ESCAPED_EXEC}\""
        ;;
    *)
        EXEC_LINE="Exec=${EXEC_PATH}"
        ;;
esac

DESKTOP_DEST="${DESKTOP_DIR}/antinomy-mod-manager.desktop"
TMP_DESKTOP="$(mktemp)"
trap 'rm -f "$TMP_DESKTOP"' EXIT

while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        Exec=*) printf '%s\n' "$EXEC_LINE" ;;
        *)      printf '%s\n' "$line" ;;
    esac
done < "$DESKTOP_SRC" > "$TMP_DESKTOP"

install -m 644 "$TMP_DESKTOP" "$DESKTOP_DEST"
rm -f "$TMP_DESKTOP"
trap - EXIT

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DESKTOP_DIR" >/dev/null 2>&1 || true
fi

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${DATA_HOME}/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Installed Antinomy Mod Manager to ${APP_DIR}"
echo "  Launcher symlink: ${BIN_DIR}/AntinomyModManager"
echo "  Desktop entry:    ${DESKTOP_DEST}"
echo "  Icon:             ${ICON_DIR}/antinomy-mod-manager.png"
echo "  User data dir:    ${USER_DATA_DIR}"

case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *)
        echo ""
        echo "Note: ${BIN_DIR} is not currently in your PATH."
        echo "You can launch Antinomy Mod Manager from your application menu or run:"
        echo "  ${BIN_DIR}/AntinomyModManager"
        ;;
esac
