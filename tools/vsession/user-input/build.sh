#!/bin/sh
# Build the listen-only user-input detector and its fixture.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
OUT=${OUT:-$ROOT/build}
mkdir -p "$OUT"
xcrun swiftc -O "$ROOT/user_input.swift" -o "$OUT/user-input-detect"
xcrun swiftc -O "$ROOT/fixture.swift" -o "$OUT/user-input-fixture"
echo "built $OUT/user-input-detect $OUT/user-input-fixture"
