#!/bin/sh
# REG-169: release CoreGraphics color spaces and keep the ADR's mouse-acceptance rule current.
set -eu
ROOT=${ROOT:?}
grep -q 'CGColorSpaceRelease(space)' "$ROOT/tools/vsession/dylib/src/vp_route_ws.m"
grep -q 'CGColorSpaceRelease(space)' "$ROOT/tools/vsession/dylib/src/vp_capture.m"
! grep -q 'ambiguous tag bits' "$ROOT/docs/adr/0005-virtual-input-session.md"
grep -q '0x200' "$ROOT/tools/vsession/README.md"
echo "CF/ADR PASS"
