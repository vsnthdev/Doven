#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(grep -m1 '^version = ' Cargo.toml | sed -E 's/version = "([^"]+)"/\1/')"
ARCH="$(uname -m)"
APP_NAME="Doven"
APP_DIR="dist/${APP_NAME}.app"
ZIP_PATH="dist/${APP_NAME}-macOS-${ARCH}.zip"

cargo build --release

rm -rf "$APP_DIR" "$ZIP_PATH"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "target/release/${APP_NAME}" "${APP_DIR}/Contents/MacOS/${APP_NAME}"
cp "assets/icon.icns" "${APP_DIR}/Contents/Resources/AppIcon.icns"

cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleExecutable</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>dev.vsnth.doven</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.developer-tools</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
</dict>
</plist>
EOF

plutil -lint "${APP_DIR}/Contents/Info.plist" >/dev/null

# Ad-hoc sign so macOS will launch the locally-built app cleanly.
codesign --force --deep --sign - "${APP_DIR}" >/dev/null

# Zip the bundle for sharing (preserves permissions and symlinks).
ditto -c -k --keepParent "${APP_DIR}" "${ZIP_PATH}"

echo "Built ${APP_DIR} (version ${VERSION})"
echo "Packaged ${ZIP_PATH}"
