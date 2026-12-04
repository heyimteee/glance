#!/bin/sh
# REG-164: deterministic override-off negative; one hover, no retry, 3/3 targets fail.
set -eu
ROOT=${ROOT:?}
S="$ROOT/tools/vsession/build/vsession-scenario"
APP="$HOME/dev/glance-v13/t84/dist/Glance.app"
for i in 1 2 3; do
    "$S" gear-click-right-after-wake-negative --app "$APP" --activation-debug immediate \
        --env GLANCE_VOCCLUSION=0 \
        --expect-fail=occlusion_override_on_regions_expanded,occlusion_override_on_gear_opens \
        --id "review-neg-$i" >"$TMP/neg-$i.log" 2>&1
    grep -q 'FAIL occlusion_override_on_regions_expanded' "$TMP/neg-$i.log"
    grep -q 'FAIL occlusion_override_on_gear_opens' "$TMP/neg-$i.log"
done
echo "REG-157 negative 3/3 PASS"
