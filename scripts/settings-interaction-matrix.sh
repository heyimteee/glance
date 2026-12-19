#!/bin/sh
# REG-T148-1: see docs/regressions.md
# The real Settings interaction matrix (09-F3), hidden tier only.
#
# #148: this script runs `settings_interaction_live --scenario all` *inside the virtual session*:
# it injects tools/vsession/dylib (below-wallpaper window level, virtual focus) and points the
# binary at a temporary HOME/data root. The test refuses to open a window without that dylib, and
# its hidden-gate guard samples the real WindowServer frontmost app and on-screen window list
# before, during and after every step. A test window outside the below-wallpaper band, any
# activation of the test process, or any `visible_before_fix` entry in the dylib log fails the
# run; the guard is also mutation-proven by the recorded red fixtures in
# crates/glance-core/tests/hidden_gate.rs.
#
# Every deterministic scenario runs in its own process, and any failure fails this script. The
# two visible-tier scenarios (`pixels`, `sidebar-live`) move the window onto the display and
# capture screen pixels; they are never part of this step and require explicit user approval via
# GLANCE_SETTINGS_VISIBLE=1. `stress` joins only when GLANCE_SETTINGS_STRESS_SECS is set.
#
# The gate also requires the matrix's positive `SETTINGS_MATRIX_OK scenarios=N` token and the
# hidden guard's `SETTINGS_MATRIX_HIDDEN_OK` token, so an arm that prints OK without running a
# scenario or without the hidden session fails instead of certifying.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
if [ -n "${GLANCE_SETTINGS_VISIBLE:-}" ]; then
    echo "error: the hidden matrix refuses GLANCE_SETTINGS_VISIBLE" >&2
    exit 64
fi
cd "$ROOT"

mkdir -p "${TMPDIR:-/tmp}/opencode"
OUT=${VSESSION_MATRIX_OUT:-"$(mktemp -d "${TMPDIR:-/tmp}/opencode/glance-settings-matrix.XXXXXX")"}
DYLIB=${VSESSION_DYLIB:-"$ROOT/tools/vsession/build/vpointer.dylib"}
SCENARIO=${VSESSION_MATRIX_SCENARIO:-all}
LOG="$OUT/matrix.log"
VP_LOG="$OUT/vp.jsonl"
mkdir -p "$OUT/data" "$OUT/qa" "$OUT/home"

# Test fixture: a failing binary must still reach the RC reporting path. The harness tests use
# this to prove that `set -eu` does not abort before the log tail and FAIL line. It is never set
# by the gate, and the second switch keeps a leaked fixture variable from bypassing the dylib,
# hidden-mode and band preconditions.
if [ -n "${VSESSION_MATRIX_BIN:-}" ] && [ "${VSESSION_MATRIX_TEST_FIXTURE:-0}" != "1" ]; then
    echo "error: VSESSION_MATRIX_BIN requires VSESSION_MATRIX_TEST_FIXTURE=1" >&2
    exit 64
fi
if [ -n "${VSESSION_MATRIX_BIN:-}" ]; then
    BIN=$VSESSION_MATRIX_BIN
    [ -x "$BIN" ] || { echo "error: fixture binary is not executable: $BIN" >&2; exit 1; }
else
    [ "$(uname -s)" = "Darwin" ] || {
        echo "error: scripts/settings-interaction-matrix.sh must run on macOS" >&2
        exit 1
    }
    case "$DYLIB" in /Applications/*) echo "refusing dylib under /Applications" >&2; exit 64;; esac
    if [ ! -f "$DYLIB" ]; then
        mkdir -p tools/vsession/build
        ( cd tools/vsession/dylib && ./build.sh >/dev/null && cp build/vpointer.dylib ../build/vpointer.dylib )
    fi
    [ -f "$DYLIB" ] || { echo "missing dylib: $DYLIB" >&2; exit 1; }

    BIN=$(CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/target} cargo test -p glance-macos \
        --test settings_interaction_live --no-run --locked --offline --message-format=json 2>/dev/null |
        python3 -c '
import json,sys
for line in sys.stdin:
    try: item=json.loads(line)
    except ValueError: continue
    if item.get("reason")=="compiler-artifact" and item.get("executable") and "settings_interaction_live" in (item.get("target",{}).get("name") or ""):
        print(item["executable"]); break
')
    if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
        echo "error: could not build/find settings_interaction_live" >&2
        exit 1
    fi
fi

echo "==> hidden Settings matrix bin=$BIN out=$OUT scenario=$SCENARIO"
# The dylib refuses to install hidden mode if its visibility hooks are missing, and the test
# refuses before AppKit creates a window if the dylib or the below-wallpaper band is absent.
if env -u GLANCE_SETTINGS_VISIBLE \
    HOME="$OUT/home" \
    GLANCE_DATA_DIR="$OUT/data" \
    GLANCE_SETTINGS_QA_DIR="$OUT/qa" \
    GLANCE_VHIDDEN=1 \
    GLANCE_VFOCUS=1 \
    GLANCE_VTRACK=1 \
    GLANCE_VINJECT="${VSESSION_INJECT:-}" \
    GLANCE_VPOINTER_LOG="$VP_LOG" \
    GLANCE_VPOINTER_CMD="$OUT/vp.cmd" \
    GLANCE_VPOINTER_STATE="$OUT/vp.state" \
    DYLD_INSERT_LIBRARIES="$DYLIB" \
    "$BIN" --scenario "$SCENARIO" >"$LOG" 2>&1
then
    RC=0
else
    RC=$?
fi
# Always show the scenario's log. With `set -e`, the old direct invocation aborted here before
# RC was read, so a failing binary produced no log and no FAIL line.
cat "$LOG"
if [ "$RC" -ne 0 ]; then
    echo "--- dylib log tail ($VP_LOG)"
    tail -40 "$VP_LOG" 2>/dev/null || true
    echo "settings matrix: FAIL rc=$RC scenario=$SCENARIO" >&2
    exit "$RC"
fi

if [ "$SCENARIO" = "all" ]; then
    if ! grep -Eq 'SETTINGS_MATRIX_OK scenarios=[1-9][0-9]*' "$LOG"; then
        echo "settings matrix: FAIL (no scenario count; the run did not exercise the matrix)" >&2
        exit 1
    fi
    if ! grep -Eq 'SETTINGS_MATRIX_HIDDEN_OK scenarios=[1-9][0-9]*' "$LOG"; then
        echo "settings matrix: FAIL (no hidden-gate token)" >&2
        exit 1
    fi
    COUNT=$(grep -c 'SETTINGS_MATRIX_HIDDEN_PASS scenario=' "$LOG" || true)
    if [ "$COUNT" -lt 11 ]; then
        echo "settings matrix: FAIL (only $COUNT of 11 scenarios reported a hidden guard pass)" >&2
        exit 1
    fi
else
    if ! grep -Eq "SETTINGS_MATRIX_HIDDEN_PASS scenario=$SCENARIO( |$)" "$LOG"; then
        echo "settings matrix: FAIL (scenario $SCENARIO reported no hidden guard pass)" >&2
        exit 1
    fi
fi
if grep -q 'SETTINGS_MATRIX_HIDDEN_FAIL' "$LOG"; then
    echo "settings matrix: FAIL (hidden guard reported a violation)" >&2
    exit 1
fi

python3 - "$VP_LOG" <<'PY'
import json, sys
installed = None
visible_before_fix = 0
for line in open(sys.argv[1], encoding="utf-8"):
    try: event = json.loads(line)
    except ValueError: continue
    if event.get("event") == "installed":
        installed = event
    if event.get("event") == "install_abort":
        raise SystemExit(f"dylib refused to install: {event}")
    if event.get("event") == "hide_fix" and event.get("visible_before_fix"):
        visible_before_fix += 1
if not installed or not installed.get("hidden") or not installed.get("hidden_hooks_ok"):
    raise SystemExit(f"dylib did not install hidden hooks: {installed}")
if visible_before_fix:
    raise SystemExit(f"dylib hid {visible_before_fix} window(s) only after they were visible")
PY

echo "settings matrix: PASS (hidden; scenarios=$SCENARIO out=$OUT)"
