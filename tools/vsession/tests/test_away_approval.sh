#!/bin/sh
# REG-172: visible/real entry points require an explicit --user-approved-away token and never
# auto-start on HIDIdleTime. Every refusal here happens before any app/session work.
set -eu
ROOT=${ROOT:?}
TMP=${TMP:?}
check_refuses() {
    name=$1
    shift
    set +e
    "$@" >"$TMP/$name.log" 2>&1
    rc=$?
    set -e
    [ "$rc" -eq 64 ] || { echo "$name exited $rc, expected 64"; cat "$TMP/$name.log"; exit 1; }
    grep -q -- "user-approved-away" "$TMP/$name.log"
}
check_refuses away "$ROOT/scripts/vsession-away-bundle.sh"
check_refuses gate "$ROOT/scripts/gate-settings.sh"
check_refuses focus "$ROOT/scripts/focus-ab.sh"
check_refuses oracle python3 "$ROOT/scripts/vsession-visible-oracle.py"
check_refuses fidelity python3 "$ROOT/scripts/vsession-fidelity.py"
check_refuses fidelity-sh "$ROOT/scripts/vsession-fidelity.sh"
check_refuses peer-tie python3 "$ROOT/scripts/vsession-peer-tie.py"
check_refuses final "$ROOT/scripts/verify-release-gate.sh" --final
# FAST-135 item 17: with an approval but no VSESSION_FIXED, the script refuses instead of
# silently testing ~/dev/glance-v13/t84 or another old app.
check_missing_app() {
    name=$1
    shift
    set +e
    env -u VSESSION_FIXED "$@" --user-approved-away token >"$TMP/$name.log" 2>&1
    rc=$?
    set -e
    [ "$rc" -eq 64 ] || { echo "$name exited $rc, expected 64"; cat "$TMP/$name.log"; exit 1; }
    grep -q -- "VSESSION_FIXED" "$TMP/$name.log"
}
check_missing_app oracle-missing-app python3 "$ROOT/scripts/vsession-visible-oracle.py"
check_missing_app fidelity-missing-app python3 "$ROOT/scripts/vsession-fidelity.py"
check_missing_app peer-tie-missing-app python3 "$ROOT/scripts/vsession-peer-tie.py"
set +e
"$ROOT/tools/vsession/build/vsessionctl" start --app "$HOME/dev/glance-v13/t84/dist/Glance.app" --visible >"$TMP/ctl.log" 2>&1
rc=$?
set -e
[ "$rc" -ne 0 ]
grep -q -- "user-approved-away" "$TMP/ctl.log"
echo "away approval PASS"
