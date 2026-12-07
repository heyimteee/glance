#!/bin/bash
# REG-T155-2: see docs/regressions.md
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
HIDDEN=0
APPROVAL=""
IDLE_FLOOR_SEC=600
ARGS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --hidden)
            HIDDEN=1; shift ;;
        --user-approved-away)
            [[ $# -ge 2 ]] || { echo "missing --user-approved-away token" >&2; exit 64; }
            APPROVAL="$2"; shift 2 ;;
        --idle-floor)
            [[ $# -ge 2 ]] || { echo "missing --idle-floor" >&2; exit 64; }
            IDLE_FLOOR_SEC="$2"; shift 2 ;;
        *) ARGS+=("$1"); shift ;;
    esac
done
if [[ ${#ARGS[@]} -gt 0 ]]; then
    set -- "${ARGS[@]}"
else
    set --
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/evidence-archive.sh
source "$ROOT/scripts/evidence-archive.sh"
if [[ "$HIDDEN" -eq 0 ]]; then
    [[ -n "$APPROVAL" ]] || {
        echo "ABORT: gate-settings is visible/real and requires --user-approved-away <token>" >&2
        exit 64
    }
    export GLANCE_USER_APPROVED_AWAY="$APPROVAL"
    case "$IDLE_FLOOR_SEC" in ''|*[!0-9]*) echo "invalid --idle-floor" >&2; exit 64 ;; esac
    [[ "$IDLE_FLOOR_SEC" -ge 180 ]] || { echo "idle floor below the approved 180 s" >&2; exit 64; }
    # HIDIdleTime is reset by our own synthetic events. The listen-only tap counts only
    # untagged/foreign input, so wait for a genuine user-quiet window.
    DETECT="$ROOT/tools/vsession/user-input/build/user-input-detect"
    [[ -x "$DETECT" ]] || "$ROOT/tools/vsession/user-input/build.sh" >/dev/null
    "$DETECT" --seconds "$IDLE_FLOOR_SEC" || {
        echo "ABORT: real user input during the ${IDLE_FLOOR_SEC}s quiet window" >&2
        exit 3
    }
fi

# Hidden tier: the same Settings gate runs under the virtual session. It never activates or
# shows anything; the repo peer is placed in the below-wallpaper band and the driver models
# frontmost=peer. Load is sampled continuously so a contended run is reported, not hidden.
if [[ "$HIDDEN" -eq 1 ]]; then
    TMP=$(mktemp -d /tmp/opencode/vsession-gate-settings.XXXXXX)
    OUT="${GLANCE_GATE_OUT:-$TMP/gate-settings.log}"
    LOAD="$TMP/load.log"
    STOP_LOAD="$TMP/stop-load"
    PEER_OUT="$TMP/peer.json"
    PEER_PID=""
    LOAD_PID=""
    CLEANED=0
    cleanup_hidden() {
        [[ "$CLEANED" -eq 1 ]] && return
        CLEANED=1
        touch "$STOP_LOAD" 2>/dev/null || true
        [[ -n "$LOAD_PID" ]] && wait "$LOAD_PID" 2>/dev/null || true
        "${VSESSION_CTL:-$ROOT/tools/vsession/build/vsessionctl}" stop >/dev/null 2>&1 || true
        if [[ -n "$PEER_PID" ]]; then
            kill "$PEER_PID" 2>/dev/null || true
            wait "$PEER_PID" 2>/dev/null || true
        fi
    }
    trap cleanup_hidden EXIT INT TERM
    APP="${GLANCE_HIDDEN_APP:-$ROOT/dist/Glance.app}"
    case "$APP" in /Applications/*) echo "refusing /Applications app" >&2; exit 64;; esac
    [[ -d "$APP" ]] || { echo "missing hidden gate app: $APP" >&2; exit 1; }
    BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
    case "$BID" in com.heyimteee.glance.dev*) ;; *) echo "refusing non-dev bundle id: $BID" >&2; exit 64;; esac
    V="${VSESSION_CTL:-$ROOT/tools/vsession/build/vsessionctl}"
    PEER_APP="${GLANCE_PEER_APP:-$ROOT/tools/vsession/peer/dist/GlancePeer.app}"
    PEER_BIN="$PEER_APP/Contents/MacOS/GlancePeer"
    if [[ ! -x "$PEER_BIN" ]]; then
        "$ROOT/tools/vsession/peer/build.sh" >/dev/null
    fi
    if [[ -s "$HOME/Library/Caches/glance-vsession/current" ]]; then
        echo "ABORT: a current virtual session exists" >&2
        exit 1
    fi
    "$PEER_BIN" --peer-out "$PEER_OUT" --peer-hidden >"$TMP/peer.log" 2>&1 &
    PEER_PID=$!
    for _ in $(seq 1 50); do
        [[ -s "$PEER_OUT" ]] && break
        sleep 0.1
    done
    PEER_BUNDLE=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PEER_APP/Contents/Info.plist")
    if [[ ! -s "$PEER_OUT" ]] || ! python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if d.get("ok") and d.get("hidden") else 1)' "$PEER_OUT"; then
        echo "error: hidden peer did not start (see $TMP/peer.log)" >&2
        exit 1
    fi
    echo "==> Hidden peer pid $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["pid"])' "$PEER_OUT") bundle $PEER_BUNDLE"
    FAST_ENV=()
    if [[ -n "${GLANCE_GATE_FAST:-}" ]]; then FAST_ENV=(--env GLANCE_GATE_FAST=1); fi
    QA_ENV=()
    if [[ "${GLANCE_HIDDEN_NO_QA:-0}" == "1" ]]; then QA_ENV=(--env GLANCE_SETTINGS_QA_DIR=); fi
    if [[ "${GLANCE_HIDDEN_NO_DIAG:-0}" == "1" ]]; then
        QA_ENV+=(--env GLANCE_VSTATUS=0 --env GLANCE_VMONITORS=0 --env GLANCE_VCAPTURE=0)
    fi
    FOCUS_ENV=()
    if [[ "${GLANCE_FOCUS_PROBE:-0}" == "1" ]]; then
        FOCUS_ENV=(--env GLANCE_FOCUS_PROBE=1 --env GLANCE_DEV_DIAG=1 --env "GLANCE_FOCUS_CAPTURE_DIR=${GLANCE_FOCUS_CAPTURE_DIR:-}")
    fi
    # --no-settings-qa: the hidden gate must exercise the shipped focus path. The Settings QA
    # branch (GLANCE_SETTINGS_QA_DIR) keys and activates the panel explicitly and would hide the
    # rule this gate now asserts.
    START=$("$V" start --app "$APP" --id gate-settings-hidden --no-settings-qa \
        --env "GLANCE_GATE_PEER_BUNDLE=$PEER_BUNDLE" \
        --env GLANCE_GATE_HIDDEN=1 ${FAST_ENV[@]+"${FAST_ENV[@]}"} ${QA_ENV[@]+"${QA_ENV[@]}"} \
        ${FOCUS_ENV[@]+"${FOCUS_ENV[@]}"} \
        --arg --glance-harness=gate-settings --arg --gate-out --arg "$OUT") || {
        echo "error: hidden session failed to start" >&2; exit 1; }
    APP_PID=$(printf '%s' "$START" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["pid"])')
    RUN_DIR=$(printf '%s' "$START" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
    echo "==> Hidden gate pid $APP_PID run=$RUN_DIR"
    python3 "$ROOT/scripts/vsession-load.py" --pid "$APP_PID" --out "$LOAD" --stop-file "$STOP_LOAD" &
    LOAD_PID=$!
    DEADLINE=$((SECONDS + 300))
    while [[ "$SECONDS" -lt "$DEADLINE" ]]; do
        grep -q "GATE done" "$OUT" 2>/dev/null && break
        kill -0 "$APP_PID" 2>/dev/null || break
        sleep 0.5
    done
    cleanup_hidden
    [[ -f "$OUT" ]] || { echo "error: hidden gate wrote no log" >&2; exit 1; }
    RC=0
    AB_ARG=()
    if [[ -n "${GLANCE_AB_EVIDENCE:-}" ]]; then AB_ARG=(--ab-evidence "$GLANCE_AB_EVIDENCE"); fi
    python3 "$ROOT/scripts/vsession-gate-classify.py" --gate "$OUT" --load "$LOAD" \
        --out "$TMP/summary.json" ${AB_ARG[@]+"${AB_ARG[@]}"} || RC=$?
    ARTIFACTS="${GLANCE_GATE_ARTIFACTS:-}"
    if [[ -z "$ARTIFACTS" ]]; then
        ARTIFACTS="$(evidence_new_run hidden gate-settings)"
    fi
    mkdir -p "$ARTIFACTS"
    cp "$OUT" "$LOAD" "$TMP/summary.json" "$ARTIFACTS/" 2>/dev/null || true
    echo "gate-settings artifacts: $ARTIFACTS"
    echo
    grep -E "GATE (PASS|FAIL|fail=|LOAD|frontmost|open_ms|switch |toggle |preview_ca_commit|idle |memory_open|close[0-9]+_mb|graphics_max_mb)" "$OUT" | tail -40 || true
    DEFERRED=$(python3 -c 'import json,sys; print(len((json.load(open(sys.argv[1])).get("memory_deferred") or [])))' "$TMP/summary.json" 2>/dev/null || echo "?")
    echo "GATE_MEMORY certified=none tier=hidden deferred=visible memory_deferred=${DEFERRED} (hidden measures memory; only the visible tier certifies)"
    rm -rf "$TMP"
    exit "$RC"
fi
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
if [[ -n "${GLANCE_GATE_OUT:-}" ]]; then
    OUT="$GLANCE_GATE_OUT"
else
    OUT="$(evidence_new_run visible gate-settings)/gate.log"
fi
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
if [[ -n "${GLANCE_GATE_APP:-}" ]]; then
    APP="${GLANCE_GATE_APP}"
    case "$APP" in /Applications/*) echo "refusing /Applications app" >&2; exit 64;; esac
    [[ -d "$APP" ]] || { echo "missing gate app: $APP" >&2; exit 1; }
    APP_NAME=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")
    BUNDLE_ID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
    case "$BUNDLE_ID" in com.heyimteee.glance.dev*) ;; *) echo "refusing non-dev bundle id: $BUNDLE_ID" >&2; exit 64;; esac
    echo "==> Using fixed gate app ${APP} (${BUNDLE_ID})"
else
    APP_NAME="GlanceGate"
    BUNDLE_ID="com.heyimteee.glance.dev.gate"
    APP="${ROOT}/dist/${APP_NAME}.app"
    echo "==> Building ${BUNDLE_ID}"
    GLANCE_BUNDLE_ID="${BUNDLE_ID}" GLANCE_APP_NAME="${APP_NAME}" "${ROOT}/scripts/bundle-macos.sh"
fi

echo "==> Building and launching the repo-owned peer (other app)"
PEER_APP="${ROOT}/tools/vsession/peer/dist/GlancePeer.app"
case "$PEER_APP" in "$ROOT/tools/vsession/peer/dist/GlancePeer.app") ;; *) echo "refusing peer path" >&2; exit 64;; esac
PEER_BIN="${PEER_APP}/Contents/MacOS/GlancePeer"
if [[ ! -x "${PEER_BIN}" ]]; then
    "${ROOT}/tools/vsession/peer/build.sh" >/dev/null
fi
PEER_OUT="${GLANCE_DATA_DIR}/gate-peer.json"
PEER_LEVEL_ARGS=()
if [[ -n "${GLANCE_PEER_LEVEL:-}" ]]; then PEER_LEVEL_ARGS=(--peer-level "${GLANCE_PEER_LEVEL}"); fi
"${PEER_BIN}" --peer-out "${PEER_OUT}" ${PEER_LEVEL_ARGS[@]+"${PEER_LEVEL_ARGS[@]}"} &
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
ABOVE_ENV=()
if [[ "${GLANCE_SETTINGS_ABOVE_DISCORD:-0}" == "1" ]]; then ABOVE_ENV=(--env GLANCE_SETTINGS_ABOVE_DISCORD=1); fi
open -W -n --env "GLANCE_DATA_DIR=${GLANCE_DATA_DIR}" \
    --env "GLANCE_GATE_PEER_BUNDLE=${PEER_BUNDLE}" ${ABOVE_ENV[@]+"${ABOVE_ENV[@]}"} \
    --stdout "${OUT}.raw" --stderr "${OUT}.raw" "${APP}" \
    --args --glance-harness=gate-settings --gate-out "${OUT}" ${SHELL_ARG}

echo
cat "${OUT}" 2>/dev/null || true
echo
echo "GATE_MEMORY certified=visible tier=visible (the visible Settings gate is the memory certifier; release.toml ceilings apply)"
[ "$PEER_PID" -gt 0 ] && kill "$PEER_PID" 2>/dev/null || true
if grep -q "^GATE PASS" "${OUT}" 2>/dev/null; then
    echo "gate-settings: PASS"
    exit 0
fi
echo "gate-settings: FAIL"
grep "^GATE fail=" "${OUT}" 2>/dev/null || true
exit 1
