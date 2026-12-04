#!/bin/sh
# Wait for an away window (HIDIdleTime >= 600 s). This script never launches, activates or
# focuses any app; it only reads IOHIDSystem and prints the current front app as the baseline.
set -eu
while :; do
    ns=$(/usr/sbin/ioreg -c IOHIDSystem |
        sed -n 's/.*"HIDIdleTime" = \([0-9]*\).*/\1/p' | head -1)
    if [ -n "$ns" ] && [ "$ns" -ge 600000000000 ]; then
        "$HOME/dev/glance-v13/focusprobe"
        exit 0
    fi
    sleep 30
done
