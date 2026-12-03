#!/usr/bin/env bash
# REG-108: see docs/regressions.md
set -euo pipefail

# Packages dist/Glance.app into a compressed, read-only macOS installer disk image
# (`dist/Glance-v1.3.3-arm64.dmg`) with an Applications symlink and custom volume icon,
# verifies integrity + mounted code signature, and copies to ~/Downloads/.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="1.3.3"
APP_NAME="Glance"
VOL_NAME="${APP_NAME} ${VERSION}"
DIST_DIR="${ROOT_DIR}/dist"
APP_DIR="${DIST_DIR}/${APP_NAME}.app"
DMG_NAME="${APP_NAME}-v${VERSION}-arm64.dmg"
DMG_PATH="${DIST_DIR}/${DMG_NAME}"
DOWNLOADS_PATH="${HOME}/Downloads/${DMG_NAME}"

SKIP_BUILD=0
COPY_TO_DOWNLOADS=1

for arg in "$@"; do
  case "${arg}" in
    --skip-build) SKIP_BUILD=1 ;;
    --no-downloads) COPY_TO_DOWNLOADS=0 ;;
    *)
      echo "usage: $0 [--skip-build] [--no-downloads]" >&2
      exit 2
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: scripts/package-dmg.sh must run on macOS" >&2
  exit 1
fi

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
  "${ROOT_DIR}/scripts/bundle-macos.sh" --production
fi

if [[ ! -d "${APP_DIR}" ]]; then
  echo "error: missing ${APP_DIR}; run scripts/bundle-macos.sh --production first" >&2
  exit 1
fi

# Never ship a dev/test identity in the release DMG (REG-152).
ACTUAL_BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "${APP_DIR}/Contents/Info.plist" 2>/dev/null || true)"
if [[ "${ACTUAL_BUNDLE_ID}" != "com.heyimteee.glance" ]]; then
  echo "error: ${APP_DIR} has bundle id '${ACTUAL_BUNDLE_ID}', expected com.heyimteee.glance; build with scripts/bundle-macos.sh --production" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/glance-dmg.XXXXXX")"
RW_DMG="${WORK_DIR}/${APP_NAME}-rw.dmg"
RW_MOUNT="${WORK_DIR}/mnt-rw"
VERIFY_MOUNT="${WORK_DIR}/mnt-verify"
STAGE_DIR="${WORK_DIR}/stage"

cleanup() {
  if [[ -d "${RW_MOUNT}" ]] && mount | grep -q " on ${RW_MOUNT} "; then
    hdiutil detach "${RW_MOUNT}" -quiet || hdiutil detach "${RW_MOUNT}" -force -quiet || true
  fi
  if [[ -d "${VERIFY_MOUNT}" ]] && mount | grep -q " on ${VERIFY_MOUNT} "; then
    hdiutil detach "${VERIFY_MOUNT}" -quiet || hdiutil detach "${VERIFY_MOUNT}" -force -quiet || true
  fi
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

mkdir -p "${STAGE_DIR}" "${RW_MOUNT}" "${VERIFY_MOUNT}" "${DIST_DIR}"

echo "==> Staging ${VOL_NAME} contents..."
ditto "${APP_DIR}" "${STAGE_DIR}/${APP_NAME}.app"
ln -s /Applications "${STAGE_DIR}/Applications"
if [[ -f "${APP_DIR}/Contents/Resources/${APP_NAME}.icns" ]]; then
  cp "${APP_DIR}/Contents/Resources/${APP_NAME}.icns" "${STAGE_DIR}/.VolumeIcon.icns"
fi

echo "==> Creating temporary read-write DMG..."
hdiutil create \
  -volname "${VOL_NAME}" \
  -srcfolder "${STAGE_DIR}" \
  -ov \
  -format UDRW \
  -fs HFS+ \
  "${RW_DMG}" >/dev/null

echo "==> Setting custom volume icon attribute..."
hdiutil attach "${RW_DMG}" -nobrowse -readwrite -mountpoint "${RW_MOUNT}" >/dev/null
if command -v SetFile >/dev/null 2>&1 && [[ -f "${RW_MOUNT}/.VolumeIcon.icns" ]]; then
  SetFile -c icnC "${RW_MOUNT}/.VolumeIcon.icns" || true
  SetFile -a C "${RW_MOUNT}" || true
fi
sync
hdiutil detach "${RW_MOUNT}" -quiet

echo "==> Compressing read-only UDZO installer (${DMG_PATH})..."
rm -f "${DMG_PATH}"
hdiutil convert "${RW_DMG}" \
  -format UDZO \
  -imagekey zlib-level=9 \
  -o "${DMG_PATH}" >/dev/null

echo "==> Verifying DMG checksum & mounted code signature..."
hdiutil verify "${DMG_PATH}"
hdiutil attach "${DMG_PATH}" -nobrowse -readonly -mountpoint "${VERIFY_MOUNT}" >/dev/null

if [[ ! -d "${VERIFY_MOUNT}/${APP_NAME}.app" ]]; then
  echo "error: ${APP_NAME}.app missing inside mounted DMG" >&2
  exit 1
fi
if [[ ! -L "${VERIFY_MOUNT}/Applications" ]] || [[ "$(readlink "${VERIFY_MOUNT}/Applications")" != "/Applications" ]]; then
  echo "error: Applications symlink missing or invalid inside mounted DMG" >&2
  exit 1
fi
codesign --verify --deep --strict --verbose=2 "${VERIFY_MOUNT}/${APP_NAME}.app"
hdiutil detach "${VERIFY_MOUNT}" -quiet

if [[ "${COPY_TO_DOWNLOADS}" -eq 1 ]]; then
  mkdir -p "${HOME}/Downloads"
  # Never overwrite a file the user already has in Downloads. A repeated copy of the same
  # release needs an explicit opt-in (`GLANCE_DMG_OVERWRITE=1`) from the release operator.
  if [[ -e "${DOWNLOADS_PATH}" && "${GLANCE_DMG_OVERWRITE:-0}" != "1" ]]; then
    echo "error: ${DOWNLOADS_PATH} already exists; refusing to overwrite it" >&2
    echo "       move/rename it, or set GLANCE_DMG_OVERWRITE=1 for this release copy" >&2
    exit 1
  fi
  cp "${DMG_PATH}" "${DOWNLOADS_PATH}"
  echo "==> Copied installer to ${DOWNLOADS_PATH}"
fi

DMG_SIZE="$(ls -lh "${DMG_PATH}" | awk '{print $5}')"
DMG_SHA256="$(shasum -a 256 "${DMG_PATH}" | awk '{print $1}')"
echo "==> DMG ready: ${DMG_PATH}"
echo "    Size:   ${DMG_SIZE}"
echo "    SHA256: ${DMG_SHA256}"
