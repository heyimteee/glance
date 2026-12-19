#!/bin/sh
# Build vsessionctl and copy the dylib next to it.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
VS=$(dirname "$ROOT")
OUT=${OUT:-$VS/build}
mkdir -p "$OUT"
swiftc -O -swift-version 5 \
    -framework AppKit -framework ApplicationServices -framework CoreGraphics \
    -o "$OUT/vsessionctl" \
    "$ROOT"/Sources/*.swift
# The read-only focus probe (front app + AX keyboard focus). A Stage host uses this repo build;
# the console default stays ~/dev/glance-v13/focusprobe (an older build of the same source).
swiftc -O -swift-version 5 -framework AppKit -framework ApplicationServices \
    -o "$OUT/focusprobe" "$VS/prototype/focusprobe.swift"
if [ -f "$VS/dylib/build/vpointer.dylib" ]; then
    rm -f "$OUT/vpointer.dylib"
    cp "$VS/dylib/build/vpointer.dylib" "$OUT/vpointer.dylib"
fi
echo "built $OUT/vsessionctl"
