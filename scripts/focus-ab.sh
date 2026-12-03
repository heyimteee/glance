#!/bin/bash
# Focus A/B: N cold opens through the real status menu for one activation mode.
# Usage: scripts/focus-ab.sh a|b [runs]
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/data-root.sh
source "${ROOT}/scripts/data-root.sh"
glance_data_root_init glance-focus-ab
trap 'glance_data_root_cleanup' EXIT
MODE="${1:-a}"
RUNS="${2:-20}"
APP_NAME="GlanceGate"
APP="${ROOT}/dist/${APP_NAME}.app"
OUT="/tmp/glance-focus-ab-${MODE}.log"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
GLANCE_BUNDLE_ID="com.heyimteee.glance.dev.gate" GLANCE_APP_NAME="${APP_NAME}" \
    "${ROOT}/scripts/bundle-macos.sh" >/dev/null
open -a TextEdit
sleep 1.5
rm -f "${OUT}"
pkill -f "${APP}/Contents/MacOS/${APP_NAME} --glance-harness=focus-ab" 2>/dev/null || true
open -W -n --env "GLANCE_DATA_DIR=${GLANCE_DATA_DIR}" \
    --stdout "${OUT}.raw" --stderr "${OUT}.raw" "${APP}" \
    --args --glance-harness=focus-ab --ab-mode="${MODE}" --ab-runs="${RUNS}" --ab-out="${OUT}"
grep -E "^AB" "${OUT}" | tail -25
