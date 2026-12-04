#!/bin/sh
# Build the repo-owned real-tier peer app. It is launched only by exact path from the gate
# scripts and is never installed into /Applications.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
APP="$ROOT/dist/GlancePeer.app"
mkdir -p "$APP/Contents/MacOS"
cp "$ROOT/Info.plist" "$APP/Contents/Info.plist"
xcrun swiftc -O "$ROOT/Sources/main.swift" -o "$APP/Contents/MacOS/GlancePeer"
codesign --force --sign - "$APP" >/dev/null
codesign --verify --deep --strict "$APP"
echo "built $APP"
