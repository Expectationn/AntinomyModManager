#!/usr/bin/env bash
# User-local uninstaller for Antinomy Mod Manager on Linux (no sudo required).
# Removes only installed application files; never deletes user playsets or settings.
set -euo pipefail

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${DATA_HOME}/antinomy-mod-manager"
ICON_FILE="${DATA_HOME}/icons/hicolor/256x256/apps/antinomy-mod-manager.png"
DESKTOP_DIR="${DATA_HOME}/applications"
DESKTOP_FILE="${DESKTOP_DIR}/antinomy-mod-manager.desktop"
USER_DATA_DIR="${DATA_HOME}/AntinomyModManager"

rm -f "${BIN_DIR}/AntinomyModManager"
rm -f "${DESKTOP_FILE}"
rm -f "${ICON_FILE}"
rm -f \
    "${APP_DIR}/AntinomyModManager" \
    "${APP_DIR}/LICENSE.txt" \
    "${APP_DIR}/THIRD_PARTY_LICENSES.md" \
    "${APP_DIR}/uninstall.sh"

if [ -d "$APP_DIR" ]; then
    rmdir "$APP_DIR" 2>/dev/null || true
fi

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DESKTOP_DIR" >/dev/null 2>&1 || true
fi

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${DATA_HOME}/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Uninstalled Antinomy Mod Manager."
echo "Your playsets, settings, and mods in ${USER_DATA_DIR} were not touched."
