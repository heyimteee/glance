#!/bin/sh
# Build the typed scenario runner; shares the driver/observer library with vsessionctl.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
VS=$(dirname "$ROOT")
OUT=${OUT:-$VS/build}
mkdir -p "$OUT"
swiftc -O -swift-version 5 \
    -framework AppKit -framework ApplicationServices -framework CoreGraphics \
    -o "$OUT/vsession-scenario" \
    "$ROOT"/Sources/*.swift \
    "$VS"/ctl/Sources/VSCore.swift \
    "$VS"/ctl/Sources/VSSession.swift \
    "$VS"/ctl/Sources/VSDriver.swift \
    "$VS"/ctl/Sources/VSObserve.swift \
    "$VS"/ctl/Sources/VSAX.swift
if [ -f "$VS/dylib/build/vpointer.dylib" ]; then
    rm -f "$OUT/vpointer.dylib"
    cp "$VS/dylib/build/vpointer.dylib" "$OUT/vpointer.dylib"
fi
echo "built $OUT/vsession-scenario"
