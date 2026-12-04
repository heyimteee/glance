#!/bin/bash
# REG-071, REG-073, REG-074, REG-079, REG-081, REG-090, REG-095: see docs/regressions.md
# Settings gate (#84): builds a real .dev bundle, puts the repo-owned peer app (feat/85-vsession)
# in front, opens Settings through the real status menu with no pre-activation, and asserts every
# target the app measured. It never launches or activates a user app.
#
# Why not a real window-server click: CGEvent.post(pid:) delivers keyboard events to our own
# process but drops synthetic mouse events for a non-frontmost window (tested on macOS 27), and
# CGEvent.post(tap:) would move the user's cursor. The harness therefore posts a real NSEvent
# with the window number through NSApplication's event queue, which exercises
# NSApplication.sendEvent -> NSWindow.sendEvent -> hit test -> acceptsFirstMouse -> control.
# Activation itself is asserted separately (active + key before the click).
set -euo pipefail
APPROVAL=""
ARGS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --user-approved-away)
            [[ $# -ge 2 ]] || { echo "missing --user-approved-away token" >&2; exit 64; }
            APPROVAL="$2"; shift 2 ;;
        *) ARGS+=("$1"); shift ;;
    esac
done
if [[ ${#ARGS[@]} -gt 0 ]]; then
    set -- "${ARGS[@]}"
else
    set --
fi
[[ -n "$APPROVAL" ]] || {
    echo "ABORT: gate-settings is visible/real and requires --user-approved-away <token>" >&2
    exit 64
}
export GLANCE_USER_APPROVED_AWAY="$APPROVAL"
idle_ns=$(/usr/sbin/ioreg -c IOHIDSystem | sed -n 's/.*"HIDIdleTime" = \([0-9]*\).*/\1/p' | head -1)
[[ -n "$idle_ns" && "$idle_ns" -ge 600000000000 ]] || {
    echo "ABORT: HIDIdleTime < 600 s (visible/real tier)" >&2; exit 3; }
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/data-root.sh
source "${ROOT}/scripts/data-root.sh"
glance_data_root_init glance-gate-settings
cleanup() {
    if [[ -n "${PEER_PID:-}" ]]; then
        kill "${PEER_PID}" 2>/dev/null || true
    fi
    glance_data_root_cleanup
}
trap cleanup EXIT

# Real-input certification: opt-in, moves the real cursor, quits Helium and the user's Glance.
# The user must have explicitly allowed this run. Preflight is inside the driver.
if [[ "${1:-}" == "--real-input" ]]; then
    mkdir -p /tmp/opencode
    # Build and exercise the exact bundle this run will drive. The driver asserts the running
    # executable's SHA-256 against the binary just built, so a stale ~/Applications copy can
    # never certify a different binary.
    export GLANCE_BUNDLE_ID="com.heyimteee.glance.dev"
    export GLANCE_APP_NAME="Glance Dev"
    "${ROOT}/scripts/bundle-macos.sh"
    REAL_APP="${ROOT}/dist/${GLANCE_APP_NAME}.app"
    REAL_BIN="${REAL_APP}/Contents/MacOS/${GLANCE_APP_NAME}"
    BUILD_ID="$(shasum -a 256 "${REAL_BIN}" | awk '{print $1}')"
    if [[ -z "${BUILD_ID}" ]]; then
        echo "error: could not hash ${REAL_BIN}" >&2
        exit 1
    fi
    PEER_APP="${ROOT}/tools/vsession/peer/dist/GlancePeer.app"
    "${ROOT}/tools/vsession/peer/build.sh" >/dev/null
    xcrun swiftc -O "${ROOT}/scripts/real_input_gate.swift" -o /tmp/opencode/glance-real-input-gate
    exec env \
        GLANCE_REAL_INPUT_APP="${REAL_APP}" \
        GLANCE_REAL_INPUT_PEER_APP="${PEER_APP}" \
        GLANCE_REAL_INPUT_BUNDLE_ID="${GLANCE_BUNDLE_ID}" \
        GLANCE_REAL_INPUT_BUILD_ID="${BUILD_ID}" \
        /tmp/opencode/glance-real-input-gate --user-approved-away "$APPROVAL" "${2:-20}"
fi
SHELL_ARG=""
if [[ "${1:-}" == "--shell" ]]; then
    SHELL_ARG="--gate-shell=${2:-never}"
    shift 2
fi
APP_NAME="GlanceGate"
BUNDLE_ID="com.heyimteee.glance.dev.gate"
APP="${ROOT}/dist/${APP_NAME}.app"
OUT="${GLANCE_GATE_OUT:-/tmp/glance-gate-settings.log}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"

echo "==> Building ${BUNDLE_ID}"
GLANCE_BUNDLE_ID="${BUNDLE_ID}" GLANCE_APP_NAME="${APP_NAME}" "${ROOT}/scripts/bundle-macos.sh"

echo "==> Building and launching the repo-owned peer (other app)"
PEER_APP="${ROOT}/tools/vsession/peer/dist/GlancePeer.app"
case "$PEER_APP" in "$ROOT/tools/vsession/peer/dist/GlancePeer.app") ;; *) echo "refusing peer path" >&2; exit 64;; esac
PEER_BIN="${PEER_APP}/Contents/MacOS/GlancePeer"
if [[ ! -x "${PEER_BIN}" ]]; then
    "${ROOT}/tools/vsession/peer/build.sh" >/dev/null
fi
PEER_OUT="${GLANCE_DATA_DIR}/gate-peer.json"
"${PEER_BIN}" --peer-out "${PEER_OUT}" &
PEER_PID=$!
for _ in $(seq 1 50); do
    [[ -s "${PEER_OUT}" ]] && break
    sleep 0.1
done
if [[ ! -s "${PEER_OUT}" ]] || ! python3 -c 'import json,sys; sys.exit(0 if json.load(open(sys.argv[1])).get("ok") else 1)' "${PEER_OUT}"; then
    echo "error: repo peer did not start (see ${PEER_OUT})" >&2
    exit 1
fi
PEER_PID="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["pid"])' "${PEER_OUT}")"
PEER_BUNDLE="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "${PEER_APP}/Contents/Info.plist")"
echo "==> Repo peer pid ${PEER_PID} bundle ${PEER_BUNDLE}"

echo "==> Clearing old gate output and launching the real bundle via LaunchServices"
rm -f "${OUT}" "${OUT}.raw"
pkill -f "${APP}/Contents/MacOS/${APP_NAME} --glance-harness=gate-settings" 2>/dev/null || true
open -W -n --env "GLANCE_DATA_DIR=${GLANCE_DATA_DIR}" \
    --env "GLANCE_GATE_PEER_BUNDLE=${PEER_BUNDLE}" \
    --stdout "${OUT}.raw" --stderr "${OUT}.raw" "${APP}" \
    --args --glance-harness=gate-settings --gate-out "${OUT}" ${SHELL_ARG}

echo
cat "${OUT}" 2>/dev/null || true
echo
[ "$PEER_PID" -gt 0 ] && kill "$PEER_PID" 2>/dev/null || true
if grep -q "^GATE PASS" "${OUT}" 2>/dev/null; then
    echo "gate-settings: PASS"
    exit 0
fi
echo "gate-settings: FAIL"
grep "^GATE fail=" "${OUT}" 2>/dev/null || true
exit 1
