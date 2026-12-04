#!/bin/sh
# REG-171: front identity is pid+bundle, not a formatted string; user vs harness changes are
# classified by HID input and test-build/peer activation.
set -eu
ROOT=${ROOT:?}
S="$ROOT/tools/vsession/build/vsession-scenario"
"$S" safety-self-test
! grep -q 'frontNow == startFront' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
grep -q 'attributeFrontChange' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
grep -q 'front_pid' "$ROOT/tools/vsession/ctl/Sources/VSObserve.swift"
echo "safety attribution PASS"
