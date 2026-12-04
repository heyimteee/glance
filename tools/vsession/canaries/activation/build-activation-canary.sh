#!/bin/sh
# REG-155: build a scratch copy of the fixed Glance build whose activation call uses the old
# cooperative pattern. The only binary change is the Objective-C selector string
# "activateIgnoringOtherApps:" -> "activate"; the bundle id is changed so it can never share the
# test build's identity. The virtual session must then FAIL the activation scenario.
#
# Usage: build-activation-canary.sh <fixed.app> <destination.app>
# Refuses /Applications and the production bundle id.
set -eu
SRC=${1:-}
DEST=${2:-}
CANARY_ROOT=${GLANCE_CANARY_ROOT:-$HOME/dev/glance-v13}
SOURCE_ROOT=${GLANCE_CANARY_SOURCE_ROOT:-$HOME/dev/glance-v13}
if [ -z "$SRC" ] || [ -z "$DEST" ]; then
    echo "usage: $0 <fixed.app> <destination.app>" >&2
    exit 2
fi
case "$SRC" in
    /Applications/*) echo "refusing production app path" >&2; exit 64 ;;
    *"/../"*|*"/..") echo "refusing source with .. path component" >&2; exit 64 ;;
    "$SOURCE_ROOT"/*) ;;
    *) echo "refusing source outside $SOURCE_ROOT" >&2; exit 64 ;;
esac
case "$DEST" in
    /Applications/*) echo "refusing /Applications canary destination" >&2; exit 64 ;;
    *"/../"*|*"/..") echo "refusing destination with .. path component" >&2; exit 64 ;;
    "$CANARY_ROOT"|"$CANARY_ROOT/") echo "refusing canary root as destination" >&2; exit 64 ;;
    "$CANARY_ROOT"/*) ;;
    *) echo "refusing destination outside $CANARY_ROOT" >&2; exit 64 ;;
esac
case "$DEST" in
    *.app) ;;
    *) echo "canary destination must end in .app" >&2; exit 64 ;;
esac
[ -d "$SRC" ] || { echo "missing source app: $SRC" >&2; exit 1; }
[ "$SRC" != "$DEST" ] || { echo "source and destination are the same" >&2; exit 64; }
SRC_BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$SRC/Contents/Info.plist")
case "$SRC_BID" in
    com.heyimteee.glance.dev*) ;;
    *) echo "refusing non-dev source bundle id: $SRC_BID" >&2; exit 64 ;;
esac
# The destination id is source.actcanary (still .dev); check it before touching DEST.
DEST_BID="${SRC_BID}.actcanary"
case "$DEST_BID" in
    com.heyimteee.glance.dev*) ;;
    *) echo "refusing non-dev canary id: $DEST_BID" >&2; exit 64 ;;
esac
rm -rf "$DEST"
mkdir -p "$(dirname "$DEST")"
cp -R "$SRC" "$DEST"
BIN="$DEST/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$DEST/Contents/Info.plist")"
python3 - "$BIN" <<'PY'
import sys
path = sys.argv[1]
with open(path, "rb") as handle:
    data = handle.read()
old = b"activateIgnoringOtherApps:"
new = b"activate\x00"
count = data.count(old)
if count < 1:
    raise SystemExit("activation selector not found; refusing to build a misleading canary")
patched = data.replace(old, new + b"\x00" * (len(old) - len(new)))
with open(path, "wb") as handle:
    handle.write(patched)
print(f"patched {count} selector reference(s)")
PY
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier ${DEST_BID}" "$DEST/Contents/Info.plist"
# Ad-hoc signing keeps the scratch copy runnable with DYLD_INSERT_LIBRARIES.
codesign --force --sign - "$DEST" >/dev/null
codesign --verify --deep --strict "$DEST"
shasum -a 256 "$BIN" "$DEST/Contents/Info.plist"
echo "built $DEST (bundle id $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$DEST/Contents/Info.plist"))"
