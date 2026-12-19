#!/bin/sh
# Independent-review harness tests (REG-158+). Run on Linux for source/C checks and on the Mac
# for the behavior checks. Every test is red on the review commit and green after the fix.
set -u
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
TMP=$(mktemp -d ${GLANCE_TMP_ROOT:-/tmp/opencode}/vsession-review.XXXXXX)
trap 'rm -rf "$TMP"' EXIT INT TERM
PASS=0; FAIL=0
run() {
    name=$1; shift
    if "$@" >"$TMP/$name.log" 2>&1; then
        PASS=$((PASS+1)); echo "PASS $name"
    else
        FAIL=$((FAIL+1)); echo "FAIL $name"; cat "$TMP/$name.log"
    fi
}
export ROOT TMP
if [ "$(uname -s)" = Darwin ]; then
    ( cd "$ROOT/tools/vsession/dylib" && ./build.sh >/dev/null && cp build/vpointer.dylib ../build/vpointer.dylib )
    ( cd "$ROOT/tools/vsession/ctl" && ./build.sh >/dev/null )
    ( cd "$ROOT/tools/vsession/scenario" && ./build.sh >/dev/null )
fi
run safety_env sh "$ROOT/tools/vsession/tests/test_safety_env.sh"
run visible_tier sh "$ROOT/tools/vsession/tests/test_visible_tier.sh"
run soak_exit sh "$ROOT/tools/vsession/tests/test_soak_exit.sh"
run expect_fail sh "$ROOT/tools/vsession/tests/test_expect_fail.sh"
run canary_identity sh "$ROOT/tools/vsession/tests/test_canary_identity.sh"
run reg157_negative sh "$ROOT/tools/vsession/tests/test_reg157_negative.sh"
run safety_attribution sh "$ROOT/tools/vsession/tests/test_safety_attribution.sh"
run away_approval sh "$ROOT/tools/vsession/tests/test_away_approval.sh"
run cursor_authority sh "$ROOT/tools/vsession/tests/test_cursor_authority.sh"
run hidden_top_strip sh "$ROOT/tools/vsession/tests/test_hidden_top_strip.sh"
run session_lock sh "$ROOT/tools/vsession/tests/test_session_lock.sh"
run calibration python3 "$ROOT/tools/vsession/tests/test_calibration.py"
run release_ceilings sh "$ROOT/tools/vsession/tests/test_release_ceilings.sh"
run final_verifies_record sh "$ROOT/tools/vsession/tests/test_final_verifies_record.sh"
run app_identity python3 "$ROOT/tools/vsession/tests/test_app_identity.py"
run load_classify python3 "$ROOT/tools/vsession/tests/test_load_classify.py"
run harness_client python3 "$ROOT/tools/vsession/tests/test_harness_client.py"
run visible_oracle python3 "$ROOT/tools/vsession/tests/test_visible_oracle.py"
run fidelity_split python3 "$ROOT/tools/vsession/tests/test_fidelity_split.py"
run peer_tie python3 "$ROOT/tools/vsession/tests/test_peer_tie.py"
run memory_tier sh "$ROOT/tools/vsession/tests/test_memory_tier.sh"
run evidence_archive python3 "$ROOT/tools/vsession/tests/test_evidence_archive.py"
run pixel_route sh -c 'cc -std=c11 -Wall -Wextra -Werror -O2 -I"$ROOT/tools/vsession/dylib/include" -o "$TMP/test_pixel_route" "$ROOT/tools/vsession/dylib/src/vp_route.c" "$ROOT/tools/vsession/tests/test_pixel_route.c" && "$TMP/test_pixel_route"'
run monitor_wrapper sh "$ROOT/tools/vsession/tests/test_monitor_wrapper.sh"
run scenario_paths sh "$ROOT/tools/vsession/tests/test_scenario_paths.sh"
run matrix_failure sh "$ROOT/tools/vsession/tests/test_matrix_failure_reporting.sh"
run canary_builder sh "$ROOT/tools/vsession/tests/test_canary_builder.sh"
run away_bundle sh "$ROOT/tools/vsession/tests/test_away_bundle.sh"
run cf_adr sh "$ROOT/tools/vsession/tests/test_cf_adr.sh"
if [ -f "$ROOT/Cargo.toml" ] && [ -d "$ROOT/crates" ]; then
    run tier_executable sh -c 'out=$(CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/dev/glance-target-v13-t85} cargo test -p glance-core --test regression_guards reg_158 2>&1); printf "%s\n" "$out"; printf "%s\n" "$out" | grep -q "1 passed"'
fi
echo "REVIEW_TESTS pass=$PASS fail=$FAIL"
[ "$FAIL" -eq 0 ]
