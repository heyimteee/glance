#!/bin/sh
# REG-162: a failed, empty or missing soak run must make the soak exit nonzero, while a
# complete run still exits zero. The old soak swallowed per-run failures (`if ! ...; then :`)
# and always returned the summary's status, so a broken matrix looked green.
set -eu
ROOT=${ROOT:?}
TMP=${TMP:?}
APP=${VSESSION_TEST_APP:-"$HOME/dev/glance-v13/t84/dist/Glance.app"}
[ -x /usr/bin/true ] || { echo "missing /usr/bin/true" >&2; exit 1; }
[ -d "$APP" ] || { echo "missing test app: $APP" >&2; exit 1; }

FAKE_CTL="$TMP/fake-ctl.sh"
cat > "$FAKE_CTL" <<'SH'
#!/bin/sh
if [ "${1:-}" = focus ]; then
    printf '{"front":"Fake(1)","front_pid":1,"front_bundle":"com.example.fake"}\n'
fi
exit 0
SH
chmod +x "$FAKE_CTL"

H="$TMP/soak-home"
mkdir -p "$H/dev/glance-v13" "$H/Library/Caches/glance-vsession"
cat > "$H/dev/glance-v13/focusprobe" <<'SH'
#!/bin/sh
echo "FOCUS front=Discord(1) keyboard=?"
SH
chmod +x "$H/dev/glance-v13/focusprobe"

run_soak() {
    tag=$1
    scenario=$2
    ctl=${3:-$FAKE_CTL}
    out="$TMP/soak-$tag"
    chmod +x "$scenario"
    if HOME="$H" VSESSION_CTL="$ctl" VSESSION_SCENARIO="$scenario" \
        VSESSION_SOAK_MODE=chained VSESSION_SOAK_OUT="$out" VSESSION_FIXED="$APP" \
        sh "$ROOT/scripts/vsession-soak.sh" 1 >"$TMP/soak-$tag.log" 2>&1; then
        rc=0
    else
        rc=$?
    fi
    {
        echo "--- $tag rc=$rc"
        cat "$TMP/soak-$tag.log"
    } >&2
    return "$rc"
}

FAIL_SCENARIO="$TMP/soak-fail.sh"
printf '#!/bin/sh\nexit 1\n' > "$FAIL_SCENARIO"

EMPTY_SCENARIO="$TMP/soak-empty.sh"
printf '#!/bin/sh\nexit 0\n' > "$EMPTY_SCENARIO"

GOOD_SCENARIO="$TMP/soak-good.sh"
cat > "$GOOD_SCENARIO" <<'SH'
#!/bin/sh
printf '\n{\n  "scenario": "soak-good",\n  "session": "/tmp/fake-run-dir",\n  "pass": 1,\n  "fail": 0,\n  "checks": [{"id": "ok", "ok": true}]\n}\n'
SH

LEAK_CTL="$TMP/leakctl.sh"
cat > "$LEAK_CTL" <<'SH'
#!/bin/sh
if [ "${1:-}" = focus ]; then
    printf '{"front":"Fake(1)","front_pid":1,"front_bundle":"com.example.fake"}\n'
fi
if [ "${1:-}" = stop ]; then
    mkdir -p "$HOME/Library/Caches/glance-vsession"
    # ADR 0013: vsession-soak.sh judges leaks against its own slot pointer
    # (current-$SLOT, slot 0 by default), never the retired shared current.
    # The pointer still names the run dir that was just stopped (the
    # "session" GOOD_SCENARIO emits), which is exactly the leak the soak's
    # slot-0 check flags: without the session field the soak never calls
    # stop and this write never happens.
    printf '%s' "${3:-}" > "$HOME/Library/Caches/glance-vsession/current-0"
fi
exit 0
SH
chmod +x "$LEAK_CTL"

if run_soak fail "$FAIL_SCENARIO"; then rc_fail=0; else rc_fail=$?; fi
if run_soak empty "$EMPTY_SCENARIO"; then rc_empty=0; else rc_empty=$?; fi
if run_soak good "$GOOD_SCENARIO"; then rc_good=0; else rc_good=$?; fi
if run_soak leak "$GOOD_SCENARIO" "$LEAK_CTL"; then rc_leak=0; else rc_leak=$?; fi
rm -f "$H/Library/Caches/glance-vsession/current-0"
[ "$rc_fail" -ne 0 ] || { echo "failed scenario returned zero" >&2; exit 1; }
[ "$rc_empty" -ne 0 ] || { echo "empty run returned zero" >&2; exit 1; }
[ "$rc_good" -eq 0 ] || { echo "complete run returned nonzero" >&2; exit 1; }
[ "$rc_leak" -ne 0 ] || { echo "leftover current session returned zero" >&2; exit 1; }

echo "soak failure propagation PASS"
