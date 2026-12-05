#!/bin/sh
# REG-173: coalesced mouseMoved notifications must not define the virtual cursor; the driver's
# atomically published state is authoritative (position and buttons).
set -eu
ROOT=${ROOT:?}
S="$ROOT/tools/vsession/build/vsession-scenario"
APP="$HOME/dev/glance-v13/t84/dist/Glance.app"
"$S" cursor-authority --app "$APP" --activation-debug immediate --id review-cursor-authority \
    >"$TMP/cursor-authority.log" 2>&1
grep -q 'PASS coalesced_cursor_authority' "$TMP/cursor-authority.log"
echo "cursor authority PASS"
