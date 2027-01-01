#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

APP_NAME="Doven"
APP_DIR="dist/${APP_NAME}.app"
INSTALL_DIR="/Applications"

./scripts/package-macos.sh

if [[ ! -d "$APP_DIR" ]]; then
    echo "error: ${APP_DIR} was not created" >&2
    exit 1
fi

echo "Installing ${APP_NAME}.app to ${INSTALL_DIR} (sudo required)…"
sudo rm -rf "${INSTALL_DIR}/${APP_NAME}.app"
sudo ditto "${APP_DIR}" "${INSTALL_DIR}/${APP_NAME}.app"

echo "Installed ${INSTALL_DIR}/${APP_NAME}.app"
