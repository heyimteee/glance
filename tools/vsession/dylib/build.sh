#!/bin/sh
# Build the virtual input session dylib (arm64 macOS) and the pure routing tests.
#   ./build.sh            -> build/vpointer.dylib
#   ./build.sh test       -> build/test_route and runs it (works on Linux too)
#   ./build.sh clean
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
OUT=${OUT:-$ROOT/build}
ARCHS=${VP_ARCHS:-arm64}
mkdir -p "$OUT"

if [ "${1:-}" = "clean" ]; then
    rm -rf "$OUT"
    exit 0
fi

if [ "${1:-}" = "test" ]; then
    CC=${CC:-clang}
    "$CC" -std=c11 -Wall -Wextra -Werror -O2 -I"$ROOT/include" \
        -o "$OUT/test_route" "$ROOT/src/vp_route.c" "$ROOT/tests/test_route.c"
    "$OUT/test_route"
    exit 0
fi

SOURCES=""
for file in "$ROOT"/src/*.m "$ROOT"/src/*.c; do
    [ -e "$file" ] || continue
    SOURCES="$SOURCES $file"
done

# shellcheck disable=SC2086
clang -dynamiclib -fobjc-arc -fblocks -fobjc-exceptions \
    -arch "$ARCHS" -mmacosx-version-min=14.0 -O2 \
    -I"$ROOT/include" \
    -Wno-deprecated-declarations -Wno-unused-parameter \
    -framework AppKit -framework Foundation -framework CoreGraphics -framework Carbon \
    -o "$OUT/vpointer.dylib" \
    $SOURCES

echo "built $OUT/vpointer.dylib"
lipo -info "$OUT/vpointer.dylib"
