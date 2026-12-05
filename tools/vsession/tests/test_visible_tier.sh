#!/bin/sh
# REG-161: visible preflight must not run hidden checks; oracle must be RAW and non-empty.
set -eu
ROOT=${ROOT:?}
grep -q 'visible_window_present' "$ROOT/tools/vsession/dylib/src/vp_preflight.m"
grep -q 'deferred_onscreen' "$ROOT/tools/vsession/dylib/src/vp_preflight.m"
grep -q 'onscreen_after_gear' "$ROOT/scripts/vsession-visible-oracle.py"
grep -q 'if (gVP.hidden)' "$ROOT/tools/vsession/dylib/src/vp_preflight.m"
! grep -q 'hidden_mode_required' "$ROOT/tools/vsession/dylib/src/vp_preflight.m"
grep -q -- '--raw' "$ROOT/scripts/vsession-visible-oracle.py"
grep -q 'phase("hover"' "$ROOT/scripts/vsession-visible-oracle.py"
grep -q 'zero routing checks' "$ROOT/scripts/vsession-visible-oracle.py"
grep -q 'routeMode = .raw' "$ROOT/tools/vsession/ctl/Sources/main.swift"
echo "visible tier source PASS"
