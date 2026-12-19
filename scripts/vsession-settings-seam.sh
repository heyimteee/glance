#!/bin/sh
# Hidden-tier Settings seam: drive open / page switch / resize / close / reopen through the
# typed snapshot/act/wait protocol (ADR 0010), checking page completeness, visibility and focus
# after every step. Dev/test builds only; the app must have the `harness` feature compiled in.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
APP=${VSESSION_HARNESS_APP:-}
FAULT=${VSESSION_HARNESS_FAULT:-}
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
PY=${PYTHON:-python3}
SOCK=${VSESSION_HARNESS_SOCKET:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-harness-$$.sock"}
OUT=${VSESSION_HARNESS_OUT:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-harness-$$.log"}
ID=${VSESSION_HARNESS_ID:-gate-settings-seam}

if [ -z "$APP" ]; then
    APP_NAME="Glance Harness"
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

ARGS="--arg --glance-harness=harness --arg --harness-socket=$SOCK"
if [ -n "$FAULT" ]; then
    ARGS="$ARGS --arg --harness-fault=$FAULT"
fi
# shellcheck disable=SC2086
START=$("$V" start --app "$APP" --id "$ID" $ARGS) || {
    echo "error: harness session failed to start" >&2
    exit 1
}
RUN_DIR=$(printf '%s' "$START" | "$PY" -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
echo "==> harness session run=$RUN_DIR socket=$SOCK app=$APP"

RC=0
"$PY" "$ROOT/scripts/vsession-harness.py" --socket "$SOCK" --scenario settings --timeout 30 >"$OUT" 2>&1 || RC=$?
cat "$OUT"
if [ "$RC" -ne 0 ]; then
    echo "--- app log tail ($RUN_DIR/app.log)"
    tail -40 "$RUN_DIR/app.log" 2>/dev/null || true
    echo "harness seam: FAIL rc=$RC out=$OUT"
    exit "$RC"
fi
echo "harness seam: PASS out=$OUT"
