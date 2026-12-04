#!/bin/sh
# Hidden-tier 100-run soak: alternate a fresh matrix (four separate sessions) with a chained
# matrix (one session). Every run starts a fresh test app; no canaries. Hidden only, test build
# only. Stops each session, keeps the front app that was present at the start, and writes
# per-run JSON plus a summary. It never launches or activates any user app.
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
RUN_FAILURES=0
RUN_RETRIES=0

focus() {
    "$V" focus 2>/dev/null | tee -a "$OUT/focus.log"
}

START_FOCUS=$(focus)
START_FRONT_PID=$(printf '%s' "$START_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_pid"])')
START_FRONT_BUNDLE=$(printf '%s' "$START_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_bundle"])')
START_FRONT=$(printf '%s' "$START_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front"])')
[ -n "$START_FRONT_PID" ] || { echo "could not read the front app baseline" >&2; exit 1; }
echo "soak front baseline=$START_FRONT pid=$START_FRONT_PID bundle=$START_FRONT_BUNDLE" | tee -a "$OUT/progress.log"
run_one() {
    tag=$1
    shift
    echo "--- run $tag" | tee -a "$OUT/progress.log"
    attempt=1
    while :; do
        RUN_FOCUS=$(focus)
        export VSESSION_BASELINE_FRONT_PID=$(printf '%s' "$RUN_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_pid"])')
        export VSESSION_BASELINE_FRONT_BUNDLE=$(printf '%s' "$RUN_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_bundle"])')
        export VSESSION_BASELINE_FRONT=$(printf '%s' "$RUN_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front"])')
        set +e
        "$@" > "$OUT/$tag.txt" 2>&1
        rc=$?
        set -e
        if [ "$rc" -ne 0 ] && [ "$attempt" -lt 2 ] &&
            grep -q "user_activity_attributed" "$OUT/$tag.txt"; then
            cp "$OUT/$tag.txt" "$OUT/retry-$tag-$attempt.txt"
            RUN_RETRIES=$((RUN_RETRIES + 1))
            echo "run $tag user-interrupted; retrying once" | tee -a "$OUT/progress.log"
            "$V" stop >/dev/null 2>&1 || true
            attempt=$((attempt + 1))
            continue
        fi
        break
    done
    if [ "$rc" -ne 0 ]; then
        RUN_FAILURES=$((RUN_FAILURES + 1))
        echo "run $tag failed rc=$rc" | tee -a "$OUT/progress.log"
    fi
    if [ ! -s "$OUT/$tag.txt" ]; then
        RUN_FAILURES=$((RUN_FAILURES + 1))
        echo "run $tag produced empty output" | tee -a "$OUT/progress.log"
    fi
    "$V" stop >/dev/null 2>&1 || true
    if [ -s "$HOME/Library/Caches/glance-vsession/current" ]; then
        RUN_FAILURES=$((RUN_FAILURES + 1))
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
    fi
done
focus >/dev/null
if [ "$RUN_FAILURES" -ne 0 ]; then
    echo "soak failed: $RUN_FAILURES run/start/output failure(s)" >&2
    exit 1
fi
summary=$(python3 - "$OUT" "$RUNS" <<'PY'
import json, sys
from pathlib import Path
out = Path(sys.argv[1]); runs = int(sys.argv[2])
total_checks = 0; flake_runs = 0; failed = {}
fresh = chain = 0
for i in range(1, runs + 1):
    files = sorted(out.glob(f"{i}-*.txt"))
    checks = 0; fails = 0; ids = []
    if not files:
        fails += 1; ids.append(f"{i}:no-run-files")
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
        if not scenarios:
            fails += 1; ids.append(f"{path.name}:empty-run")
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
)
echo "$summary"
echo "SOAK_RETRIES user_interrupted=$RUN_RETRIES"
case "$summary" in
    *"flake_runs=0"*) ;;
    *) exit 1 ;;
esac
echo "soak artifacts: $OUT"
