#!/bin/sh
# Fixture test: tagged harness events are ignored; an untagged synthetic from another pid counts.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
D="$ROOT/build/user-input-detect"
F="$ROOT/build/user-input-fixture"
TMP=${TMPDIR:-/tmp/opencode}
mkdir -p "$TMP"

"$D" --seconds 3 >"$TMP/user-input-tagged.log" 2>&1 &
P=$!
sleep 0.5
"$F" --tagged
RC=0
wait "$P" || RC=$?
if [ "$RC" -ne 0 ]; then
    cat "$TMP/user-input-tagged.log" >&2
    echo "FAIL: tagged event was counted" >&2
    exit 1
fi
grep -q "QUIET seconds=3" "$TMP/user-input-tagged.log"

"$D" --seconds 3 >"$TMP/user-input-untagged.log" 2>&1 &
P=$!
sleep 0.5
"$F" --untagged
RC=0
wait "$P" || RC=$?
if [ "$RC" -ne 1 ]; then
    cat "$TMP/user-input-untagged.log" >&2
    echo "FAIL: untagged event was not counted" >&2
    exit 1
fi
grep -q "USER_INPUT" "$TMP/user-input-untagged.log"
echo "user-input detector PASS tagged=ignored untagged=counted"
