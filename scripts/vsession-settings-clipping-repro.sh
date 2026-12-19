#!/bin/sh
# REG-T105-1, REG-T106-1
# Clipping reproduction: seeded open / switch / resize / close cycles in the hidden tier.
#
# This is the deterministic-replay form of the Settings clipping bug (synthesis §4, H-C). It is
# a race between the staged Settings build and AppKit's window fitting: on some opens the pane
# scroll copies a transient placeholder frame, so the active page ends up short (e.g.
# 24,175 450x285 against 24,16 450x444) and the bottom of the page is clipped. The explorer
# never reads logs; every verdict is the product-authored snapshot from the typed seam (ADR 0010).
#
# A seed reproduces the exact delay/action plan. The command exits non-zero when any step's
# snapshot has a violation: it was red on the unfixed tree (REG-T105-1) and is green once #106's
# derived pane geometry lands. The hidden Mac gate runs the minimal sequence.
#
# Dev/test builds only. Hidden tier only. The app must have the `harness` feature compiled in.
#
# Environment:
#   VSESSION_REPRO_APP       existing harness .app (default: build "Glance Clipping Repro")
#   VSESSION_REPRO_SEED      seed for the plan (default 105)
#   VSESSION_REPRO_CYCLES    open/close cycles (default 24)
#   VSESSION_REPRO_SEQUENCE  mixed (switch/resize too) or minimal (open/close only)
#   VSESSION_REPRO_MAX_DELAY_MS  upper bound for a seeded delay (default 250)
#   VSESSION_REPRO_OUT       transcript path
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
APP=${VSESSION_REPRO_APP:-}
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
PY=${PYTHON:-python3}
SEED=${VSESSION_REPRO_SEED:-105}
CYCLES=${VSESSION_REPRO_CYCLES:-24}
SEQUENCE=${VSESSION_REPRO_SEQUENCE:-mixed}
MAX_DELAY=${VSESSION_REPRO_MAX_DELAY_MS:-250}
SOCK=${VSESSION_REPRO_SOCKET:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-clipping-$$.sock"}
OUT=${VSESSION_REPRO_OUT:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-clipping-$$.log"}
ID=${VSESSION_REPRO_ID:-clipping-repro-$SEED-$$}

if [ -z "$APP" ]; then
    APP_NAME="Glance Clipping Repro"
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
    --arg --glance-harness=harness --arg --harness-socket="$SOCK") || {
    echo "error: harness session failed to start" >&2
    exit 1
}
RUN_DIR=$(printf '%s' "$START" | "$PY" -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
echo "==> clipping session run=$RUN_DIR socket=$SOCK app=$APP seed=$SEED cycles=$CYCLES sequence=$SEQUENCE"

RC=0
"$PY" "$ROOT/scripts/vsession-harness.py" --socket "$SOCK" \
    --scenario clipping-explorer --timeout 30 \
    --seed "$SEED" --cycles "$CYCLES" --max-delay-ms "$MAX_DELAY" --sequence "$SEQUENCE" \
    >"$OUT" 2>&1 || RC=$?
cat "$OUT"
if [ "$RC" -ne 0 ]; then
    echo "--- app log tail ($RUN_DIR/app.log)"
    tail -20 "$RUN_DIR/app.log" 2>/dev/null || true
    echo "clipping repro: FAIL rc=$RC out=$OUT seed=$SEED cycles=$CYCLES"
    exit "$RC"
fi
echo "clipping repro: PASS out=$OUT seed=$SEED cycles=$CYCLES"
