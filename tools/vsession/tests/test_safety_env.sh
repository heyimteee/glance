#!/bin/sh
# REG-160: safety switches are harness-owned; apps must be .dev under ~/dev/glance-v13.
set -eu
ROOT=${ROOT:?}
grep -q 'GLANCE_VHIDDEN' "$ROOT/tools/vsession/ctl/Sources/VSSession.swift"
grep -q 'GLANCE_VFOCUS' "$ROOT/tools/vsession/ctl/Sources/VSSession.swift"
grep -q 'safetyReserved' "$ROOT/tools/vsession/ctl/Sources/VSSession.swift"
for key in GLANCE_VHIDDEN GLANCE_VFOCUS GLANCE_VTRACK GLANCE_VMONITORS GLANCE_VENFORCE GLANCE_VNOPIXEL; do
    grep -q "\"$key\"" "$ROOT/tools/vsession/ctl/Sources/VSSession.swift"
done
grep -q 'allowedRoot' "$ROOT/tools/vsession/ctl/Sources/VSSession.swift"
grep -q 'com.heyimteee.glance.dev' "$ROOT/tools/vsession/ctl/Sources/VSSession.swift"
! grep -q 'GLANCE_VFOCUS=0' "$ROOT/scripts/vsession-hidden-consistency.sh"
! grep -q 'GLANCE_VFOCUS=0' "$ROOT/scripts/vsession-fidelity.py"
if [ "$(uname -s)" = Darwin ]; then
    V="$ROOT/tools/vsession/build/vsessionctl"
    APP="$HOME/dev/glance-v13/t84/dist/Glance.app"
    "$V" start --app "$APP" --id review-focus --env GLANCE_VFOCUS=0 >/dev/null 2>&1
    sleep 0.5
    D=$(cat "$HOME/Library/Caches/glance-vsession/current")
    pid=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["pid"])' "$D/session.json")
    envline=$(ps eww -p "$pid")
    "$V" stop >/dev/null 2>&1 || true
    printf '%s\n' "$envline" | grep -q 'GLANCE_VFOCUS=1'
    ! printf '%s\n' "$envline" | grep -q 'GLANCE_VFOCUS=0' 
    cp -R "$APP" "$TMP/Unsafe.app"
    set +e
    "$V" start --app "$TMP/Unsafe.app" --id review-unsafe >/dev/null 2>&1
    rc=$?
    "$V" stop >/dev/null 2>&1 || true
    set -e
    [ "$rc" -ne 0 ]
fi
echo "safety env/app identity PASS"
