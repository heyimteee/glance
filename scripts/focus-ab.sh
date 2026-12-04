#!/bin/bash
# Focus A/B: N cold opens through the real status menu for one activation mode.
# Usage: scripts/focus-ab.sh a|b [runs]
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
    echo "ABORT: focus-ab is visible/real and requires --user-approved-away <token>" >&2
    exit 64
}
export GLANCE_USER_APPROVED_AWAY="$APPROVAL"
idle_ns=$(/usr/sbin/ioreg -c IOHIDSystem | sed -n 's/.*"HIDIdleTime" = \([0-9]*\).*/\1/p' | head -1)
[[ -n "$idle_ns" && "$idle_ns" -ge 600000000000 ]] || {
    echo "ABORT: HIDIdleTime < 600 s (visible/real tier)" >&2; exit 3; }
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/data-root.sh
source "${ROOT}/scripts/data-root.sh"
glance_data_root_init glance-focus-ab
PEER_PID=""
cleanup() {
    if [[ -n "${PEER_PID:-}" ]]; then
        kill "${PEER_PID}" 2>/dev/null || true
    fi
    glance_data_root_cleanup
}
trap cleanup EXIT
MODE="${1:-a}"
RUNS="${2:-20}"
APP_NAME="GlanceGate"
APP="${ROOT}/dist/${APP_NAME}.app"
OUT="/tmp/glance-focus-ab-${MODE}.log"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
GLANCE_BUNDLE_ID="com.heyimteee.glance.dev.gate" GLANCE_APP_NAME="${APP_NAME}" \
    "${ROOT}/scripts/bundle-macos.sh" >/dev/null
PEER_APP="${ROOT}/tools/vsession/peer/dist/GlancePeer.app"
PEER_BIN="${PEER_APP}/Contents/MacOS/GlancePeer"
if [[ ! -x "${PEER_BIN}" ]]; then
    "${ROOT}/tools/vsession/peer/build.sh" >/dev/null
fi
PEER_OUT="${GLANCE_DATA_DIR}/focus-ab-peer.json"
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
rm -f "${OUT}"
pkill -f "${APP}/Contents/MacOS/${APP_NAME} --glance-harness=focus-ab" 2>/dev/null || true
open -W -n --env "GLANCE_DATA_DIR=${GLANCE_DATA_DIR}" \
    --env "GLANCE_GATE_PEER_BUNDLE=${PEER_BUNDLE}" \
    --stdout "${OUT}.raw" --stderr "${OUT}.raw" "${APP}" \
    --args --glance-harness=focus-ab --ab-mode="${MODE}" --ab-runs="${RUNS}" --ab-out="${OUT}"
[[ -n "${PEER_PID:-}" ]] && kill "$PEER_PID" 2>/dev/null || true
grep -E "^AB" "${OUT}" | tail -25
