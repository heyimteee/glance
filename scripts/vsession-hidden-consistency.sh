#!/bin/sh
# REG-156 hidden self-consistency: all hooks vs minimal hooks, both in hidden mode.
# REG-T151-1: compare the settled notch state, never the racing `source=regions` flag.
#
# This is deliberately NOT the visible fidelity guard: both runs share the hidden window
# level, so it cannot prove the hidden distortion is absent. The visible reference lives in
# scripts/vsession-fidelity.sh and requires an away window (HIDIdleTime > 600 s).
#
# Runs the same hidden hover sequence with all features and with a minimal-hook mode, then
# waits for a fresh product `reason=expanded` decision and a quiet hit-region/input window, and
# compares the Rune input regions, the hover decision sequence, the visible window geometry and
# the settled `ignoresMouseEvents` state. Rune prints the
# `ignore=` field of a `source=regions` trace line *before* the observe that applies that
# region, so that field is a pre-observe sample; scripts/vsession_settled.py records it for
# diagnostics but judges the panel flag from `vsessionctl state`. The regression this catches:
# hover-before-release and tracking-on-button changed the expanded input regions / delivered
# click (gear dead), or an expanded notch that no longer accepts the pointer. Hidden mode only;
# test builds only.
#
# VSESSION_MEDIA_ADAPTER=<dir> points the app at a synthetic MediaRemote adapter (a stub
# script plus the vendored framework) so a run can exercise the media-playing state without
# touching the user's players. The check then requires a `media.selection ... state=Playing`
# line in each half; it does not compare media fields.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
APP=${VSESSION_FIXED:?VSESSION_FIXED is required (the fixed .dev test app path)}
SETTLE=${VSESSION_SETTLE_DEADLINE:-10}
case "$APP" in /Applications/*) echo "refusing production app path" >&2; exit 64;; esac
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
[ "$BID" != "com.heyimteee.glance" ] || { echo "refusing production bundle id" >&2; exit 64; }
[ -x "$V" ] || { echo "missing $V" >&2; exit 1; }
TMP=$(mktemp -d /tmp/vsession-fidelity.XXXXXX)
PIDFILE="$TMP/pid"
cleanup() {
    if [ -s "$PIDFILE" ]; then
        "$V" stop --session "$(cat "$PIDFILE")" >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT INT TERM

capture() {
    name=$1
    shift
    if [ -n "${VSESSION_MEDIA_ADAPTER:-}" ]; then
        set -- "$@" --env "GLANCE_MEDIAREMOTE_ADAPTER_DIR=$VSESSION_MEDIA_ADAPTER"
    fi
    START=$("$V" start --app "$APP" --id "fidelity-$name" \
        --env RUNE_OVERLAY_TRACE_INPUT=1 --env GLANCE_WAKE_TRACE=1 "$@") \
        || { echo "fidelity $name start failed" >&2; exit 1; }
    D=$(printf '%s' "$START" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
    PID=$(printf '%s' "$START" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["pid"])')
    printf '%s\n' "$D" > "$PIDFILE"
    # Park the virtual pointer outside before the app can interpret its launch-time pointer
    # position: a real cursor near the notch otherwise opens it during startup and the hover
    # sequence below would never run a fresh expansion. Then give the app its startup time and
    # the leave/collapse delay before entering.
    "$V" move 900 600 1 --session "$D" >/dev/null
    sleep 5
    SINCE=$(python3 "$ROOT/scripts/vsession_settled.py" mark --dir "$D")
    "$V" move 900 8 20 --session "$D" >/dev/null
    # Wait for a fresh product `reason=expanded` decision plus a stable hit region and panel
    # flag; a timeout is a clear FIDELITY FAIL, never a longer sleep or a retry.
    python3 "$ROOT/scripts/vsession_settled.py" observe --dir "$D" --ctl "$V" \
        --deadline "$SETTLE" --label "$name" --since "$SINCE" > "$TMP/$name.settled.json"
    if [ -n "${VSESSION_MEDIA_ADAPTER:-}" ]; then
        playing=0
        for f in "$D/data/Logs/Glance.log.1" "$D/data/Logs/Glance.log"; do
            [ -f "$f" ] || continue
            grep -q 'code=media\.selection .*state=Playing' "$f" && playing=1
        done
        [ "$playing" -eq 1 ] || {
            echo "fidelity $name: synthetic media never reached the notch" >&2
            exit 1
        }
    fi
    "$V" stop --session "$D" >/dev/null 2>&1
    : > "$PIDFILE"
}

capture all
capture minimal --env GLANCE_VSTATUS=0 --env GLANCE_VCAPTURE=0 \
    --env GLANCE_VLOG=0 --env GLANCE_VROUTE=0

if ! python3 "$ROOT/scripts/vsession_settled.py" compare \
    --all "$TMP/all.settled.json" --minimal "$TMP/minimal.settled.json"; then
    echo "fidelity artifacts: $TMP" >&2
    exit 1
fi
rm -rf "$TMP"
echo "vsession hidden consistency: PASS (all vs minimal hooks; settled input accepts the pointer in both; visible fidelity NOT exercised)"
