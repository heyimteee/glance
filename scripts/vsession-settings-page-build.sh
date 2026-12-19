#!/bin/sh
# Page-build seam: select, close/reopen and resize while one post-show Settings page build is
# deliberately held in an unfinished phase. Dev/test builds only; the app must have the
# `harness` feature compiled in.
#
#   scripts/vsession-settings-page-build.sh [construct|layout|raster]
#
# The fault makes the phase turn schedule the next turn 400 ms later, so the scenario has a
# deterministic window in which the page is not finished. The typed harness never reads logs:
# every verdict is the product-authored snapshot from ADR 0010.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
PHASE=${1:-layout}
case "$PHASE" in construct|layout|raster) ;; *) echo "usage: $0 [construct|layout|raster]" >&2; exit 64 ;; esac
APP=${VSESSION_HARNESS_APP:-}
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
PY=${PYTHON:-python3}
SOCK=${VSESSION_HARNESS_SOCKET:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-page-build-$$.sock"}
OUT=${VSESSION_HARNESS_OUT:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-page-build-$$.log"}
ID=${VSESSION_HARNESS_ID:-page-build-$PHASE}

if [ -z "$APP" ]; then
    APP_NAME="Glance Page Build"
    GLANCE_BUNDLE_ID=com.heyimteee.glance.dev GLANCE_APP_NAME="$APP_NAME" \
        "$ROOT/scripts/bundle-macos.sh" --harness >/dev/null
    APP="$ROOT/dist/$APP_NAME.app"
fi

case "$APP" in /Applications/*) echo "refusing production app path" >&2; exit 64;; esac
[ -d "$APP" ] || { echo "missing harness app: $APP" >&2; exit 1; }
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
case "$BID" in com.heyimteee.glance.dev*) ;; *) echo "refusing non-dev bundle id: $BID" >&2; exit 64;; esac

if [ ! -x "$V" ]; then
    ( cd "$ROOT/tools/vsession/ctl" && ./build.sh >/dev/null )
fi
if [ ! -f "$ROOT/tools/vsession/build/vpointer.dylib" ]; then
    ( cd "$ROOT/tools/vsession/dylib" && ./build.sh >/dev/null && cp build/vpointer.dylib ../build/vpointer.dylib )
fi

rm -f "$SOCK"
mkdir -p "$(dirname "$SOCK")"
START=""
RUN_DIR=""
cleanup() {
    [ -n "$RUN_DIR" ] && "$V" stop --session "$RUN_DIR" >/dev/null 2>&1 || true
    rm -f "$SOCK"
}
trap cleanup EXIT INT TERM

START=$("$V" start --app "$APP" --id "$ID" \
    --arg --glance-harness=harness --arg --harness-socket="$SOCK" \
    --arg "--harness-fault=hold-page-build:$PHASE") || {
    echo "error: harness session failed to start" >&2
    exit 1
}
RUN_DIR=$(printf '%s' "$START" | "$PY" -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
echo "==> page-build session run=$RUN_DIR socket=$SOCK app=$APP phase=$PHASE"

RC=0
"$PY" "$ROOT/scripts/vsession-harness.py" --socket "$SOCK" --scenario page-build \
    --phase "$PHASE" --timeout 30 >"$OUT" 2>&1 || RC=$?
cat "$OUT"
if [ "$RC" -ne 0 ]; then
    echo "--- app log tail ($RUN_DIR/app.log)"
    tail -40 "$RUN_DIR/app.log" 2>/dev/null || true
    echo "page-build seam: FAIL rc=$RC out=$OUT phase=$PHASE"
    exit "$RC"
fi
echo "page-build seam: PASS out=$OUT phase=$PHASE"
