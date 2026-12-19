#!/bin/sh
# REG-T154-1 hidden scenario: the compact pill's time row has one owner and reads adjacent.
#
# Launches the dev build in the below-wallpaper hidden tier (never the user's app, cursor,
# players or front app) with a synthetic MediaRemote adapter. The stub reports `0:28 / 4:09`
# first; after the probe has captured it, the probe writes the advance marker and the stub
# reports `33:34 / 1:00:09`. The app-side probe captures the native compact row at both
# durations, asserts the pill stayed compact and checks that the slash sits between the two
# values on one baseline, geometrically and in the captured pixels.
#
# Usage: sh scripts/vsession-compact-time-hidden.sh <Glance.app>
#   VSESSION_CTL overrides tools/vsession/build/vsessionctl.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
APP=${1:-${VSESSION_FIXED:?VSESSION_FIXED is required (the fixed .dev test app path)}}
case "$APP" in /Applications/*) echo "refusing production app path" >&2; exit 64;; esac
[ -d "$APP" ] || { echo "missing app: $APP" >&2; exit 1; }
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
case "$BID" in com.heyimteee.glance.dev*) ;; *) echo "refusing bundle id: $BID" >&2; exit 64;; esac
[ -x "$V" ] || { echo "missing $V" >&2; exit 1; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/glance-compact-time.XXXXXX")
PIDFILE="$TMP/pid"
cleanup() {
    if [ -s "$PIDFILE" ]; then
        "$V" stop --session "$(cat "$PIDFILE")" >/dev/null 2>&1 || true
    fi
    rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

AD="$TMP/adapter"
mkdir -p "$AD/MediaRemoteAdapter.framework" "$TMP/captures"
: > "$AD/MediaRemoteAdapter.framework/MediaRemoteAdapter"
: > "$AD/MediaRemoteAdapterTestClient"
cat > "$AD/mediaremote-adapter.pl" <<'PERL'
#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if (!defined $command) { exit 2; }
if ($command =~ /TestClient/) {
    shift @ARGV;
    exit 0;
}
if ($command eq 'test') { exit 0; }
my $advance = $ENV{GLANCE_COMPACT_TIME_ADVANCE} // '';
my $long = $advance ne '' && -e $advance;
my $payload = $long
  ? '{"bundleIdentifier":"test.browser","title":"Long compact probe","artist":"Synthetic",' .
    '"durationMicros":3609000000,"elapsedTimeMicros":2014000000,"playbackRate":1,"playing":true}'
  : '{"bundleIdentifier":"test.browser","title":"Short compact probe","artist":"Synthetic",' .
    '"durationMicros":249000000,"elapsedTimeMicros":28000000,"playbackRate":1,"playing":true}';
if ($command eq 'get') { print $payload, "\n"; exit 0; }
if ($command eq 'stream') {
    while (1) {
        my $advanced = $advance ne '' && -e $advance;
        my $now = $advanced
          ? '{"bundleIdentifier":"test.browser","title":"Long compact probe","artist":"Synthetic",' .
            '"durationMicros":3609000000,"elapsedTimeMicros":2014000000,"playbackRate":1,"playing":true}'
          : '{"bundleIdentifier":"test.browser","title":"Short compact probe","artist":"Synthetic",' .
            '"durationMicros":249000000,"elapsedTimeMicros":28000000,"playbackRate":1,"playing":true}';
        print '{"type":"data","diff":false,"payload":', $now, '}', "\n";
        select undef, undef, undef, 0.25;
    }
}
exit 0;
PERL
chmod +x "$AD/mediaremote-adapter.pl"

START=$("$V" start --app "$APP" --id "compact-time-$$" --activation-debug immediate \
    --env "GLANCE_MEDIAREMOTE_ADAPTER_DIR=$AD" \
    --env "GLANCE_COMPACT_TIME_PROBE=1" \
    --env "GLANCE_COMPACT_TIME_ADVANCE=$TMP/advance" \
    --env "GLANCE_COMPACT_TIME_OUT=$TMP/captures" \
    --arg --glance-harness=compact-time) || {
        echo "compact-time hidden: start failed" >&2
        exit 1
    }
D=$(printf '%s' "$START" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
PID=$(printf '%s' "$START" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["pid"])')
printf '%s\n' "$D" > "$PIDFILE"

RESULT=""
for _ in $(seq 1 90); do
    if [ -f "$D/app.log" ] && grep -q '^COMPACT_TIME_PROBE result ' "$D/app.log"; then
        RESULT=$(grep '^COMPACT_TIME_PROBE result ' "$D/app.log" | tail -1)
        break
    fi
    if ! kill -0 "$PID" 2>/dev/null; then
        break
    fi
    sleep 1
done

if [ -n "${GLANCE_EVIDENCE_DIR:-}" ] && [ -d "$TMP/captures" ]; then
    mkdir -p "$GLANCE_EVIDENCE_DIR"
    cp "$TMP/captures"/compact-time-*.png "$GLANCE_EVIDENCE_DIR"/ 2>/dev/null || true
    cp "$D/app.log" "$GLANCE_EVIDENCE_DIR/compact-time-app.log" 2>/dev/null || true
fi

"$V" stop --session "$D" >/dev/null 2>&1 || true
: > "$PIDFILE"

if [ -z "$RESULT" ]; then
    echo "compact-time hidden: FAIL (no probe result)" >&2
    tail -40 "$D/app.log" >&2 || true
    exit 1
fi
echo "$RESULT"
case "$RESULT" in
    *"ok=true"*) echo "compact-time hidden: PASS"; exit 0 ;;
    *) echo "compact-time hidden: FAIL" >&2; exit 1 ;;
esac
