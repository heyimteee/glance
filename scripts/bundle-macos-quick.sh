#!/usr/bin/env bash
# Fast, unshipped test app for `glance-gate quick`.
#
# This is deliberately separate from scripts/bundle-macos.sh: the release packaging path is never
# touched by quick. The output is dist-quick/GlanceQuick.app with the `quick-app` cargo profile,
# bundle id com.heyimteee.glance.dev.quick and Contents/Resources/GlanceBuildKind=quick. Memory,
# latency, calibration, packaging and release stages refuse a bundle with that marker.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="0.0.0"
APP_NAME="${GLANCE_QUICK_APP_NAME:-GlanceQuick}"
BUNDLE_ID="${GLANCE_QUICK_BUNDLE_ID:-com.heyimteee.glance.dev.quick}"
if [[ "${BUNDLE_ID}" == "com.heyimteee.glance" ]]; then
  echo "error: the production bundle id cannot be a quick build" >&2
  exit 64
fi
DIST_DIR="${ROOT_DIR}/dist-quick"
APP_DIR="${DIST_DIR}/${APP_NAME}.app"
TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT_DIR}/target}"
BIN_PATH="${TARGET_DIR}/quick-app/glance-app"
ADAPTER_SRC="${ROOT_DIR}/vendor/mediaremote-adapter"
ADAPTER_DEST="${APP_DIR}/Contents/Resources/MediaRemoteAdapter"
MALLOC_SPACE_EFFICIENT="${GLANCE_MALLOC_SPACE_EFFICIENT:-1}"

for arg in "$@"; do
  case "${arg}" in
    --help|-h)
      sed -n '2,/^set -/p' "${BASH_SOURCE[0]}" | sed '$d'
      exit 0
      ;;
    *)
      echo "usage: $0" >&2
      exit 2
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: scripts/bundle-macos-quick.sh must run on macOS" >&2
  exit 1
fi

if [[ ! -f "${ADAPTER_SRC}/mediaremote-adapter.pl" || ! -d "${ADAPTER_SRC}/MediaRemoteAdapter.framework" || ! -f "${ADAPTER_SRC}/MediaRemoteAdapterTestClient" ]]; then
  echo "error: missing vendored MediaRemoteAdapter at ${ADAPTER_SRC}" >&2
  exit 1
fi

echo "==> Building quick-app binary (glance-app v${VERSION})..."
(cd "${ROOT_DIR}" && cargo build --profile quick-app --locked -p glance-app)

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "error: quick-app binary not found at ${BIN_PATH}" >&2
  exit 1
fi

echo "==> Assembling ${APP_DIR}..."
rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/${APP_NAME}"
chmod +x "${APP_DIR}/Contents/MacOS/${APP_NAME}"

echo "==> Bundling BSD-3 MediaRemoteAdapter..."
mkdir -p "${ADAPTER_DEST}"
ditto "${ADAPTER_SRC}/MediaRemoteAdapter.framework" "${ADAPTER_DEST}/MediaRemoteAdapter.framework"
cp "${ADAPTER_SRC}/mediaremote-adapter.pl" "${ADAPTER_DEST}/mediaremote-adapter.pl"
chmod +x "${ADAPTER_DEST}/mediaremote-adapter.pl"
cp "${ADAPTER_SRC}/MediaRemoteAdapterTestClient" "${ADAPTER_DEST}/MediaRemoteAdapterTestClient"
chmod +x "${ADAPTER_DEST}/MediaRemoteAdapterTestClient"
cp "${ADAPTER_SRC}/LICENSE" "${ADAPTER_DEST}/LICENSE"
cp "${ADAPTER_SRC}/README.md" "${ADAPTER_DEST}/README.md"
cp "${ROOT_DIR}/THIRD_PARTY_LICENSES.md" "${APP_DIR}/Contents/Resources/THIRD_PARTY_LICENSES.md"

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
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSEnvironment</key>
    <dict>
        <key>MallocSpaceEfficient</key>
        <string>${MALLOC_SPACE_EFFICIENT}</string>
    </dict>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.utilities</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
    <key>NSCalendarsFullAccessUsageDescription</key>
    <string>Glance reads today's calendar events on demand to display your upcoming schedule inside the notch.</string>
    <key>NSCalendarsUsageDescription</key>
    <string>Glance reads today's calendar events on demand to display your upcoming schedule inside the notch.</string>
    <key>NSRemindersFullAccessUsageDescription</key>
    <string>Glance reads due reminders and toggles completion status inline inside the notch.</string>
    <key>NSRemindersUsageDescription</key>
    <string>Glance reads due reminders and toggles completion status inline inside the notch.</string>
    <key>NSAppleEventsUsageDescription</key>
    <string>Glance sends lightweight playback controls and reads active track info from Apple Music and Spotify when they are running.</string>
</dict>
</plist>
EOF

plutil -lint "${APP_DIR}/Contents/Info.plist"
APP_COMMIT="${GLANCE_APP_COMMIT:-$(git -C "${ROOT_DIR}" rev-parse HEAD 2>/dev/null || echo unknown)}"
printf '%s\n' "${APP_COMMIT}" > "${APP_DIR}/Contents/Resources/GlanceCommit"
printf 'quick\n' > "${APP_DIR}/Contents/Resources/GlanceBuildKind"

echo "==> Ad-hoc code signing ${APP_DIR}..."
codesign --force --sign - "${ADAPTER_DEST}/MediaRemoteAdapter.framework"
codesign --force --deep --sign - "${APP_DIR}"
codesign --verify --deep --strict --verbose=2 "${APP_DIR}"

BIN_SIZE="$(ls -lh "${APP_DIR}/Contents/MacOS/${APP_NAME}" | awk '{print $5}')"
APP_SIZE="$(du -sh "${APP_DIR}" | awk '{print $1}')"
echo "==> Quick bundle ready: ${APP_DIR} (binary=${BIN_SIZE}, bundle=${APP_SIZE})"
