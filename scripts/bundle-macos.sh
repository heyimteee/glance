#!/usr/bin/env bash
set -euo pipefail

# Packages the stripped release binary into a verified, ad-hoc signed macOS .app bundle
# (`dist/Glance.app`) with Glance.icns built from assets/app-icon.png (1024x1024) and all
# required macOS 14+ TCC usage descriptions.
#
# `--quick` is the fast, unshipped test app for `glance-gate quick`: the `quick-app` cargo
# profile, `dist-quick/GlanceQuick.app`, a distinct bundle id and a GlanceBuildKind marker.
# The default path (release, dist/Glance.app, production rules) is unchanged.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="1.3.5"
PRODUCTION=0
HARNESS=0
QUICK=0
for arg in "$@"; do
  case "${arg}" in
    --production) PRODUCTION=1 ;;
    --harness) HARNESS=1 ;;
    --quick) QUICK=1 ;;
    *)
      echo "usage: $0 [--production] [--harness] [--quick]" >&2
      exit 2
      ;;
  esac
done
if [[ "${PRODUCTION}" -eq 1 && "${HARNESS}" -eq 1 ]]; then
  echo "error: --harness is a dev/test build only; the production bundle never compiles it" >&2
  exit 64
fi
if [[ "${PRODUCTION}" -eq 1 && "${QUICK}" -eq 1 ]]; then
  echo "error: --quick is a fast test build; it can never be the production bundle" >&2
  exit 64
fi
if [[ "${QUICK}" -eq 1 ]]; then
  VERSION="0.0.0-quick"
  APP_NAME="${GLANCE_QUICK_APP_NAME:-GlanceQuick}"
  BUNDLE_ID="${GLANCE_QUICK_BUNDLE_ID:-com.heyimteee.glance.quick}"
  if [[ "${BUNDLE_ID}" == "com.heyimteee.glance" ]]; then
    echo "error: the production bundle id requires --production" >&2
    exit 64
  fi
else
  APP_NAME="${GLANCE_APP_NAME:-Glance}"
  # Dev/test builds use a distinct bundle id by default. Only an explicit `--production`
  # produces the shipped id, so a gate/CI invocation can never request TCC or write data under
  # the user's production Glance identity by accident (REG-152).
  if [[ "${PRODUCTION}" -eq 1 ]]; then
    BUNDLE_ID="${GLANCE_BUNDLE_ID:-com.heyimteee.glance}"
  else
    BUNDLE_ID="${GLANCE_BUNDLE_ID:-com.heyimteee.glance.dev}"
    if [[ "${BUNDLE_ID}" == "com.heyimteee.glance" ]]; then
      echo "error: the production bundle id requires --production" >&2
      exit 64
    fi
  fi
fi
DIST_DIR="${ROOT_DIR}/dist"
if [[ "${QUICK}" -eq 1 ]]; then
  DIST_DIR="${ROOT_DIR}/dist-quick"
fi
APP_DIR="${DIST_DIR}/${APP_NAME}.app"
TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT_DIR}/target}"
PROFILE="release"
if [[ "${QUICK}" -eq 1 ]]; then
  PROFILE="quick-app"
fi
BIN_PATH="${TARGET_DIR}/${PROFILE}/glance-app"
# LaunchServices applies LSEnvironment to Finder/Login Item launches. The gate exports the
# same value when it execs the binary directly, so both paths measure the shipped allocator.
MALLOC_SPACE_EFFICIENT="${GLANCE_MALLOC_SPACE_EFFICIENT:-1}"
ICON_SRC="${ROOT_DIR}/assets/app-icon.png"
ADAPTER_SRC="${ROOT_DIR}/vendor/mediaremote-adapter"
ADAPTER_DEST="${APP_DIR}/Contents/Resources/MediaRemoteAdapter"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: scripts/bundle-macos.sh must run on macOS" >&2
  exit 1
fi

if [[ "${QUICK}" -ne 1 && ! -f "${ICON_SRC}" ]]; then
  echo "error: missing app icon source at ${ICON_SRC}" >&2
  exit 1
fi

if [[ ! -f "${ADAPTER_SRC}/mediaremote-adapter.pl" || ! -d "${ADAPTER_SRC}/MediaRemoteAdapter.framework" || ! -f "${ADAPTER_SRC}/MediaRemoteAdapterTestClient" ]]; then
  echo "error: missing vendored MediaRemoteAdapter at ${ADAPTER_SRC}" >&2
  exit 1
fi

echo "==> Building ${PROFILE} binary (glance-app v${VERSION})..."
# The typed harness endpoint is an explicit dev/test build (ADR 0010); the shipped bundle is
# built without it (ADR 0009). It is inert unless launched with --harness-socket.
FEATURES=()
if [[ "${HARNESS}" -eq 1 ]]; then
  FEATURES=(--features harness)
fi
# macOS ships bash 3.2, where `set -u` rejects an empty "${FEATURES[@]}". Expand the array only
# when it has elements.
if [[ "${QUICK}" -eq 1 ]]; then
  (cd "${ROOT_DIR}" && cargo build --profile quick-app --locked -p glance-app ${FEATURES[@]+"${FEATURES[@]}"})
else
  (cd "${ROOT_DIR}" && cargo build --release --locked -p glance-app ${FEATURES[@]+"${FEATURES[@]}"})
fi

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "error: release binary not found at ${BIN_PATH}" >&2
  exit 1
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/glance-iconset.XXXXXX")"
trap 'rm -rf "${TMP_DIR}"' EXIT

ICONSET_DIR="${TMP_DIR}/${APP_NAME}.iconset"
ICNS_OUT="${TMP_DIR}/${APP_NAME}.icns"
mkdir -p "${ICONSET_DIR}"

if [[ "${QUICK}" -eq 1 ]]; then
  echo "==> Skipping the icon for the quick test bundle"
else
  echo "==> Generating ${APP_NAME}.icns from ${ICON_SRC}..."
  render_icon() {
    local px="$1"
    local name="$2"
    sips -z "${px}" "${px}" "${ICON_SRC}" --out "${ICONSET_DIR}/${name}" >/dev/null
  }

  render_icon 16   "icon_16x16.png"
  render_icon 32   "icon_16x16@2x.png"
  render_icon 32   "icon_32x32.png"
  render_icon 64   "icon_32x32@2x.png"
  render_icon 128  "icon_128x128.png"
  render_icon 256  "icon_128x128@2x.png"
  render_icon 256  "icon_256x256.png"
  render_icon 512  "icon_256x256@2x.png"
  render_icon 512  "icon_512x512.png"
  render_icon 1024 "icon_512x512@2x.png"

  iconutil -c icns "${ICONSET_DIR}" -o "${ICNS_OUT}"
fi

echo "==> Assembling ${APP_DIR}..."
rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/${APP_NAME}"
chmod +x "${APP_DIR}/Contents/MacOS/${APP_NAME}"
if [[ "${QUICK}" -ne 1 ]]; then
  cp "${ICNS_OUT}" "${APP_DIR}/Contents/Resources/${APP_NAME}.icns"
fi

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
    <key>CFBundleIconFile</key>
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
if [[ "${QUICK}" -eq 1 ]]; then
  # The runner reads this marker and refuses the bundle for memory, latency, calibration,
  # packaging and release stages. The shared gate scripts do not read it yet (deferred).
  printf 'quick\n' > "${APP_DIR}/Contents/Resources/GlanceBuildKind"
fi

echo "==> Ad-hoc code signing ${APP_DIR}..."
codesign --force --sign - "${ADAPTER_DEST}/MediaRemoteAdapter.framework"
codesign --force --deep --sign - "${APP_DIR}"
codesign --verify --deep --strict --verbose=2 "${APP_DIR}"

BIN_SIZE="$(ls -lh "${APP_DIR}/Contents/MacOS/${APP_NAME}" | awk '{print $5}')"
APP_SIZE="$(du -sh "${APP_DIR}" | awk '{print $1}')"
echo "==> Bundle ready: ${APP_DIR} (binary=${BIN_SIZE}, bundle=${APP_SIZE})"
