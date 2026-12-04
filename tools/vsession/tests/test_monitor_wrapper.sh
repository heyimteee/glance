#!/bin/sh
# REG-166: global monitor handlers only see tagged events; real WindowServer events are dropped.
set -eu
ROOT=${ROOT:?}
grep -q 'global_monitor_dropped_untagged' "$ROOT/tools/vsession/dylib/src/vp_monitors.m"
grep -q 'VP_TAG_LOCAL' "$ROOT/tools/vsession/dylib/src/vp_monitors.m"
grep -q 'wrapper' "$ROOT/tools/vsession/dylib/src/vp_monitors.m"
grep -q 'vp_tags.h' "$ROOT/tools/vsession/dylib/src/vp_monitors.m"
echo "monitor wrapper PASS"
