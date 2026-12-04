#!/bin/sh
# REG-163: --expect-fail must name the target and pass setup; a wrong target is a harness error.
set -eu
ROOT=${ROOT:?}
S="$ROOT/tools/vsession/build/vsession-scenario"
CANARY="$HOME/dev/glance-v13/canary027/dist/GlanceCanary027.app"
set +e
"$S" reg027 --app "$CANARY" --activation-debug immediate --id review-exp-ok \
    --expect-fail=hover_opens_with_settings_behind_another_app >"$TMP/ok.log" 2>&1
ok=$?
"$S" reg027 --app "$CANARY" --activation-debug immediate --id review-exp-wrong \
    --expect-fail=not_a_real_target >"$TMP/wrong.log" 2>&1
wrong=$?
set -e
[ "$ok" -eq 0 ]
[ "$wrong" -eq 2 ]
grep -q 'expect-fail mismatch' "$TMP/wrong.log"
echo "expect-fail target PASS"
