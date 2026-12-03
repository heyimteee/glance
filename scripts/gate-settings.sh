#!/bin/bash
# REG-071, REG-073, REG-074, REG-079, REG-081, REG-090, REG-095: see docs/regressions.md
# Settings gate (#84): builds a real .dev bundle, puts TextEdit in front, opens Settings through
# the real status menu with no pre-activation, and asserts every target the app measured.
#
# Why not a real window-server click: CGEvent.post(pid:) delivers keyboard events to our own
# process but drops synthetic mouse events for a non-frontmost window (tested on macOS 27), and
# CGEvent.post(tap:) would move the user's cursor. The harness therefore posts a real NSEvent
# with the window number through NSApplication's event queue, which exercises
# NSApplication.sendEvent -> NSWindow.sendEvent -> hit test -> acceptsFirstMouse -> control.
# Activation itself is asserted separately (active + key before the click).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/data-root.sh
source "${ROOT}/scripts/data-root.sh"
glance_data_root_init glance-gate-settings
trap 'glance_data_root_cleanup' EXIT

# Real-input certification: opt-in, moves the real cursor, quits Helium and the user's Glance.
# The user must have explicitly allowed this run. Preflight is inside the driver.
if [[ "${1:-}" == "--real-input" ]]; then
    mkdir -p /tmp/opencode
    xcrun swiftc -O "${ROOT}/scripts/real_input_gate.swift" -o /tmp/opencode/glance-real-input-gate
    exec /tmp/opencode/glance-real-input-gate "${2:-20}"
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

echo "==> Bringing TextEdit to the front (the gate measures against a real frontmost app)"
open -a TextEdit
sleep 1.5

echo "==> Clearing old gate output and launching the real bundle via LaunchServices"
rm -f "${OUT}" "${OUT}.raw"
pkill -f "${APP}/Contents/MacOS/${APP_NAME} --glance-harness=gate-settings" 2>/dev/null || true
open -W -n --env "GLANCE_DATA_DIR=${GLANCE_DATA_DIR}" \
    --stdout "${OUT}.raw" --stderr "${OUT}.raw" "${APP}" \
    --args --glance-harness=gate-settings --gate-out "${OUT}" ${SHELL_ARG}

echo
cat "${OUT}" 2>/dev/null || true
echo
if grep -q "^GATE PASS" "${OUT}" 2>/dev/null; then
    echo "gate-settings: PASS"
    exit 0
fi
echo "gate-settings: FAIL"
grep "^GATE fail=" "${OUT}" 2>/dev/null || true
exit 1
