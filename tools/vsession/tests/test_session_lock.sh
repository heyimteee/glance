#!/bin/sh
# A second vsessionctl start must fail loudly while a session is active; per-id current survives.
set -eu
ROOT=${ROOT:?}
V="$ROOT/tools/vsession/build/vsessionctl"
APP=${VSESSION_FIXED:-"$HOME/dev/glance-v13/t84/dist/Glance.app"}
"$V" stop >/dev/null 2>&1 || true
"$V" start --app "$APP" --id lock-a >/dev/null 2>&1
if "$V" start --app "$APP" --id lock-b >${GLANCE_TMP_ROOT:-/tmp/opencode}/lock-b.out 2>&1; then
    echo "second start unexpectedly succeeded" >&2; "$V" stop >/dev/null 2>&1; exit 1
fi
grep -q "another session is active" ${GLANCE_TMP_ROOT:-/tmp/opencode}/lock-b.out
"$V" stop >/dev/null 2>&1
"$V" start --app "$APP" --id lock-c >/dev/null 2>&1
"$V" stop >/dev/null 2>&1
echo "session lock PASS"
