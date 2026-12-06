#!/bin/sh
# REG-156 hidden self-consistency: all hooks vs minimal hooks, both in hidden mode.
#
# This is deliberately NOT the visible fidelity guard: both runs share the hidden window
# level, so it cannot prove the hidden distortion is absent. The visible reference lives in
# scripts/vsession-fidelity.sh and requires an away window (HIDIdleTime > 600 s).
#
# Runs the same hidden hover sequence with all features and with a minimal-hook mode, then
# compares the Rune input regions, the hover decision sequence and the visible window geometry.
# The regression this catches: hover-before-release and tracking-on-button changed the expanded
# input regions / delivered click (gear dead). Hidden mode only; test builds only.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
APP=${VSESSION_FIXED:-"$HOME/dev/glance-v13/t84/dist/Glance.app"}
case "$APP" in /Applications/*) echo "refusing production app path" >&2; exit 64;; esac
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
[ "$BID" != "com.heyimteee.glance" ] || { echo "refusing production bundle id" >&2; exit 64; }
[ -x "$V" ] || { echo "missing $V" >&2; exit 1; }
TMP=$(mktemp -d /tmp/vsession-fidelity.XXXXXX)
PIDFILE="$TMP/pid"
cleanup() {
    if [ -s "$PIDFILE" ]; then
        "$V" stop >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT INT TERM

capture() {
    name=$1
    shift
    "$V" start --app "$APP" --id "fidelity-$name" --env RUNE_OVERLAY_TRACE_INPUT=1 "$@" \
        >/dev/null 2>&1 || { echo "fidelity $name start failed" >&2; exit 1; }
    D=$(cat "$HOME/Library/Caches/glance-vsession/current")
    PID=$(python3 -c "import json;print(json.load(open('$D/session.json'))['pid'])")
    printf '%s\n' "$D" > "$PIDFILE"
    sleep 5
    "$V" move 900 600 1 >/dev/null
    "$V" move 900 8 20 >/dev/null
    sleep 1.5
    grep 'source=regions' "$D/app.log" | tail -1 |
        sed -E 's/.*(frame=.*regions=\[\[[^]]*\]\]).*/\1/' > "$TMP/$name.regions"
    # Hover decisions are `hover.decision` events in the structured log (#90). Read the
    # rotated file first so a long run's early decisions are included.
    : > "$TMP/$name.hover"
    for f in "$D/data/Logs/Glance.log.1" "$D/data/Logs/Glance.log"; do
        [ -f "$f" ] || continue
        sed -nE 's/^.* code=hover\.decision //p' "$f" >> "$TMP/$name.hover"
    done
    if ! grep -q 'decision=' "$TMP/$name.hover"; then
        echo "fidelity $name: no hover decisions in the diagnostic log" >&2
        exit 1
    fi
    "$V" state > "$TMP/$name.state.json"
    python3 - "$TMP/$name.state.json" > "$TMP/$name.geometry" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))["result"]
for w in r["windows"]:
    if w["window"] >= 2**32:
        continue
    print(w["class"], w["frame"], "visible", w["visible"], "alpha", w["alpha"])
PY
    "$V" stop >/dev/null 2>&1
    : > "$PIDFILE"
}

capture all
capture minimal --env GLANCE_VSTATUS=0 --env GLANCE_VCAPTURE=0 \
    --env GLANCE_VLOG=0 --env GLANCE_VROUTE=0

fail=0
for kind in regions hover geometry; do
    if ! diff -u "$TMP/all.$kind" "$TMP/minimal.$kind"; then
        echo "FIDELITY FAIL: $kind differs between all and minimal hooks" >&2
        fail=1
    fi
done
if [ "$fail" -ne 0 ]; then
    echo "fidelity artifacts: $TMP" >&2
    exit 1
fi
rm -rf "$TMP"
echo "vsession hidden consistency: PASS (all vs minimal hooks; visible fidelity NOT exercised)"
