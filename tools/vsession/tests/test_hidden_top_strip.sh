#!/bin/sh
# REG-177 hidden top-strip: the menu bar is the real WS owner, but the expanded test notch
# (intended level 27) must still route the virtual click LOCAL.
set -eu
ROOT=${ROOT:?}
V="$ROOT/tools/vsession/build/vsessionctl"
APP="$HOME/dev/glance-v13/t84/dist/Glance.app"
"$V" start --app "$APP" --id review-hidden-top --activation-debug immediate >/dev/null 2>&1
trap '"$V" stop >/dev/null 2>&1 || true' EXIT INT TERM
"$V" move 900 600 4 --raw >/dev/null 2>&1
"$V" move 900 8 20 --raw >/dev/null 2>&1
sleep 2.5
"$V" route 900 0 > "$TMP/hidden-top.json" 2>&1
python3 - "$TMP/hidden-top.json" <<'PY'
import json, sys
d=json.load(open(sys.argv[1])); m=d.get("model", {})
assert m.get("target"), d
assert "ws_is_self" in m.get("why","") or "above_ws" in m.get("why",""), d
print("hidden top-strip LOCAL", m.get("why"))
PY
echo "hidden top strip PASS"
