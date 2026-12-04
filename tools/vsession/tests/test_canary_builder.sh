#!/bin/sh
# REG-168: canary builder never rm -rf outside its canary root or /Applications.
set -eu
ROOT=${ROOT:?}
SRC="$HOME/dev/glance-v13/t84/dist/Glance.app"
ROOTDIR="$TMP/canary-root"; OUTSIDE="$TMP/outside/Canary.app"
ESCAPE="$TMP/escape.app"
mkdir -p "$ROOTDIR" "$OUTSIDE" "$ESCAPE"; echo keep > "$OUTSIDE/marker"; echo keep > "$ESCAPE/marker"
set +e
GLANCE_CANARY_ROOT="$ROOTDIR" sh "$ROOT/tools/vsession/canaries/activation/build-activation-canary.sh" "$SRC" "$OUTSIDE" >"$TMP/builder.log" 2>&1
rc=$?
set -e
[ "$rc" -ne 0 ]
[ "$(cat "$OUTSIDE/marker")" = keep ]
set +e
sh "$ROOT/tools/vsession/canaries/activation/build-activation-canary.sh" "$SRC" "/Applications/GlanceReviewCanary.app" >"$TMP/builder2.log" 2>&1
rc2=$?
sh "$ROOT/tools/vsession/canaries/activation/build-activation-canary.sh" "$TMP/outside-src/Glance.app" "$ROOTDIR/Canary.app" >"$TMP/builder3.log" 2>&1
rc3=$?
sh "$ROOT/tools/vsession/canaries/activation/build-activation-canary.sh" "$SRC" "$ROOTDIR/../escape.app" >"$TMP/builder4.log" 2>&1
rc4=$?
set -e
[ "$rc2" -ne 0 ]
[ "$rc3" -ne 0 ]
[ "$rc4" -ne 0 ]
[ "$(cat "$ESCAPE/marker")" = keep ]
[ ! -e "$ROOTDIR/Canary.app" ]
echo "canary builder guards PASS"
