#!/bin/sh
# Hidden-tier 100-run soak: alternate a fresh matrix (four separate sessions) with a chained
# matrix (one session). Every run starts a fresh test app; no canaries. Hidden only, test build
# only. Stops each session, keeps Discord front, and writes per-run JSON plus a summary.
#
# Usage: scripts/vsession-soak.sh [runs]   (default 100; even runs are fresh, odd chained)
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
S=${VSESSION_SCENARIO:-"$ROOT/tools/vsession/build/vsession-scenario"}
APP=${VSESSION_FIXED:-"$HOME/dev/glance-v13/t84/dist/Glance.app"}
RUNS=${1:-100}
MODE=${VSESSION_SOAK_MODE:-alternate}
OUT=${VSESSION_SOAK_OUT:-"/tmp/opencode/vsession-soak-$(date +%Y%m%dT%H%M%S)"}
mkdir -p "$OUT"
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
[ "$BID" != "com.heyimteee.glance" ] || { echo "refusing production bundle id" >&2; exit 64; }
case "$APP" in /Applications/*) echo "refusing production path" >&2; exit 64;; esac
[ -x "$V" ] && [ -x "$S" ] || { echo "missing harness binaries" >&2; exit 1; }
if [ -s "$HOME/Library/Caches/glance-vsession/current" ]; then
    echo "refusing to soak with a current session; stop it first" >&2
    exit 1
fi

cleanup() {
    "$V" stop >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

focus() {
    "$HOME/dev/glance-v13/focusprobe" 2>/dev/null | tee -a "$OUT/focus.log"
}

focus >/dev/null
run_one() {
    tag=$1
    shift
    echo "--- run $tag" | tee -a "$OUT/progress.log"
    if ! "$@" > "$OUT/$tag.txt" 2>&1; then
        :
    fi
    "$V" stop >/dev/null 2>&1 || true
    if [ -s "$HOME/Library/Caches/glance-vsession/current" ]; then
        echo "run $tag left a current session" | tee -a "$OUT/progress.log"
        "$V" stop >/dev/null 2>&1 || true
    fi
}

for i in $(seq 1 "$RUNS"); do
    if [ "$MODE" = "chained" ]; then
        run_one "$i-chain" "$S" chain --app "$APP" --activation-debug immediate \
            --id "soak-$i-chain"
    elif [ $((i % 2)) -eq 0 ]; then
        for sc in hidden-flow reg027 reg076 menu-settings; do
            run_one "$i-fresh-$sc" "$S" "$sc" --app "$APP" --activation-debug immediate \
                --id "soak-$i-fresh-$sc"
        done
    else
        run_one "$i-chain" "$S" chain --app "$APP" --activation-debug immediate \
            --id "soak-$i-chain"
    fi
    if [ $((i % 10)) -eq 0 ]; then
        focus >/dev/null
        if ! "$HOME/dev/glance-v13/focusprobe" | grep -q "front=Discord"; then
            echo "focus changed at run $i" | tee -a "$OUT/progress.log"
            exit 4
        fi
    fi
done
python3 - "$OUT" "$RUNS" <<'PY'
import json, sys
from pathlib import Path
out = Path(sys.argv[1]); runs = int(sys.argv[2])
total_checks = 0; flake_runs = 0; failed = {}
fresh = chain = 0
for i in range(1, runs + 1):
    files = sorted(out.glob(f"{i}-*.txt"))
    checks = 0; fails = 0; ids = []
    for path in files:
        text = path.read_text(errors="ignore")
        at = text.find("\n{\n")
        if at < 0:
            at = text.find("{\n")
        try:
            data = json.loads(text[at:])
        except Exception as error:
            fails += 1; ids.append(f"{path.name}:unparsable:{error}"); continue
        scenarios = data.get("scenarios", [data])
        for scenario in scenarios:
            checks += int(scenario.get("pass", 0)) + int(scenario.get("fail", 0))
            for check in scenario.get("checks", []):
                if not check.get("ok"):
                    fails += 1
                    ids.append(f"{scenario.get('scenario', '?')}:{check.get('id')}")
    if any(out.glob(f"{i}-fresh-*")):
        fresh += 1
    if (out / f"{i}-chain.txt").exists():
        chain += 1
    total_checks += checks
    if fails:
        flake_runs += 1
        for ident in ids:
            failed[ident] = failed.get(ident, 0) + 1
        print(f"FLAKE run={i} checks={checks} fails={fails} ids={','.join(ids)}")
print(f"SOAK runs={runs} fresh_matrices={fresh} chained={chain} checks={total_checks} "
      f"flake_runs={flake_runs}")
for ident, count in sorted(failed.items()):
    print(f"FLAKE_ID count={count} id={ident}")
PY
focus >/dev/null
echo "soak artifacts: $OUT"
