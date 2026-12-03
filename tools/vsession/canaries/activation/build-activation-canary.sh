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
if [ -z "$SRC" ] || [ -z "$DEST" ]; then
    echo "usage: $0 <fixed.app> <destination.app>" >&2
    exit 2
fi
case "$SRC" in
    /Applications/*) echo "refusing production app path" >&2; exit 64 ;;
esac
SRC_BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$SRC/Contents/Info.plist")
if [ "$SRC_BID" = "com.heyimteee.glance" ]; then
    echo "refusing production bundle id" >&2
    exit 64
fi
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
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier ${SRC_BID}.actcanary" "$DEST/Contents/Info.plist"
# Ad-hoc signing keeps the scratch copy runnable with DYLD_INSERT_LIBRARIES.
codesign --force --sign - "$DEST" >/dev/null
codesign --verify --deep --strict "$DEST"
shasum -a 256 "$BIN" "$DEST/Contents/Info.plist"
echo "built $DEST (bundle id $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$DEST/Contents/Info.plist"))"
