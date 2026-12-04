#!/bin/sh
# Verify a canary bundle's identity, not just its directory. The gate must never run a canary
# that was replaced by the fixed app or a different build.
# Usage: vsession-canary-identity.sh <app> <expected-bundle-id> <expected-sha256>
set -eu
APP=${1:-}
EXPECTED_BID=${2:-}
EXPECTED_HASH=${3:-}
CANARY_ROOT=${GLANCE_CANARY_ROOT:-$HOME/dev/glance-v13}
case "$APP" in
    /Applications/*) echo "refusing /Applications canary" >&2; exit 64 ;;
    *"/../"*|*"/..") echo "refusing canary with .. path component" >&2; exit 64 ;;
    "$CANARY_ROOT"/*) ;;
    *) echo "refusing canary outside $CANARY_ROOT" >&2; exit 64 ;;
esac
[ -d "$APP" ] || { echo "missing canary app: $APP" >&2; exit 1; }
case "$EXPECTED_BID" in com.heyimteee.glance.dev*) ;; *) echo "non-dev expected id" >&2; exit 64;; esac
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
[ "$BID" = "$EXPECTED_BID" ] || { echo "canary bundle id mismatch: $BID != $EXPECTED_BID" >&2; exit 1; }
BIN="$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")"
[ -f "$BIN" ] || { echo "missing canary binary" >&2; exit 1; }
HASH=$(shasum -a 256 "$BIN" | awk '{print $1}')
[ "$HASH" = "$EXPECTED_HASH" ] || { echo "canary hash mismatch: $HASH != $EXPECTED_HASH" >&2; exit 1; }
echo "canary identity OK $BID $HASH"
