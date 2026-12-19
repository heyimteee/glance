#!/bin/sh
# Hidden interaction-audit capture set: light/dark panes at 720x500 and 1100x760, plus the
# focus-ring states. Runs the standalone Settings QA harness with the virtual-session dylib in
# hidden mode and captures each window by its own window id (no forced redraw, no screen pixels).
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
OUT=${GLANCE_AUDIT_OUT:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/vsession-audit-$(date +%Y%m%dT%H%M%S)"}
DYLIB=${VSESSION_DYLIB:-"$ROOT/tools/vsession/build/vpointer.dylib"}
mkdir -p "$OUT/captures" "$OUT/data"
if [ ! -f "$DYLIB" ]; then
    ( cd "$ROOT/tools/vsession/dylib" && ./build.sh >/dev/null && cp build/vpointer.dylib ../build/vpointer.dylib )
fi
if [ ! -f "$DYLIB" ]; then
    echo "error: missing $DYLIB" >&2
    exit 1
fi
cd "$ROOT"
BIN=$(CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/target} cargo test -p glance-macos \
    --test settings_window_qa_live --no-run --message-format=json 2>/dev/null |
    python3 -c '
import json,sys
for line in sys.stdin:
    try: item=json.loads(line)
    except ValueError: continue
    if item.get("reason")=="compiler-artifact" and item.get("executable") and "settings_window_qa_live" in (item.get("target",{}).get("name") or ""):
        print(item["executable"]); break
')
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
    echo "error: could not build/find settings_window_qa_live" >&2
    exit 1
fi
echo "==> hidden Settings audit bin=$BIN out=$OUT"
env \
    GLANCE_DATA_DIR="$OUT/data" \
    GLANCE_SETTINGS_QA_DIR="$OUT/captures" \
    GLANCE_VSESSION_CAPTURE=own \
    GLANCE_VHIDDEN=1 \
    GLANCE_VFOCUS=1 \
    GLANCE_VTRACK=1 \
    GLANCE_VPOINTER_LOG="$OUT/vp.jsonl" \
    DYLD_INSERT_LIBRARIES="$DYLIB" \
    "$BIN" >"$OUT/audit.log" 2>&1
RC=$?
COUNT=$(find "$OUT/captures" -name '*.png' | wc -l | tr -d ' ')
echo "==> captures=$COUNT rc=$RC"
grep -E "OPEN ready=|DONE open=" "$OUT/audit.log" || true
if [ "$RC" -ne 0 ] || [ "$COUNT" -lt 27 ]; then
    tail -30 "$OUT/audit.log" >&2
    echo "hidden Settings audit: FAIL" >&2
    exit 1
fi
echo "hidden Settings audit: PASS captures=$COUNT out=$OUT"
