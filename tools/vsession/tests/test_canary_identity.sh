#!/bin/sh
# REG-163: canary identity is bundle id + binary hash, not directory existence.
set -eu
ROOT=${ROOT:?}
HELPER="$ROOT/scripts/vsession-canary-identity.sh"
[ -x "$HELPER" ]
IDENTITY="$ROOT/tools/vsession/canaries/identity.json"
for pair in "canary027:$HOME/dev/glance-v13/canary027/dist/GlanceCanary027.app" \
            "e2e_pre076:$HOME/dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app" \
            "activation:$HOME/dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app"; do
    key=${pair%%:*}; app=${pair#*:}
    bid=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))[sys.argv[2]]["bundle_id"])' "$IDENTITY" "$key")
    hash=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))[sys.argv[2]]["sha256"])' "$IDENTITY" "$key")
    "$HELPER" "$app" "$bid" "$hash"
done
FAKE="$TMP/Fake.app"; mkdir -p "$FAKE/Contents/MacOS"
printf 'x' > "$FAKE/Contents/MacOS/Fake"
cat > "$FAKE/Contents/Info.plist" <<'PL'
<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.heyimteee.glance.dev.fake</string><key>CFBundleExecutable</key><string>Fake</string></dict></plist>
PL
set +e
"$HELPER" "$FAKE" "com.heyimteee.glance.dev.fake" "0000" >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -ne 0 ]
echo "canary identity PASS"
