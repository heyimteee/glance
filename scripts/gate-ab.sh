#!/bin/sh
# Paired, interleaved A/B of two app builds on one host (ADR 0014): the regression-detection
# verdict of a Stage Host. Each repetition is one quick Settings run (GLANCE_GATE_AB=1) of one
# arm with a fresh data root; arms alternate in ABBA order; the verdict is
# scripts/gate_ab_stats.py's. Never certifies a release.
#
#   scripts/gate-ab.sh --baseline APP --candidate APP --out DIR
#                      [--pairs 24] [--max-pairs 60] [--warmup 2] [--seed 20261214] [--hidden]
#
# Visible runs need what gate-settings.sh needs for its visible path (the caller's approval in
# GLANCE_USER_APPROVED_AWAY, the peer app, no hidden watcher); --hidden runs the hidden tier.
# Exit: the verdict's (0 pass, 1 regression, 3 broken, 4 insufficient), 2 usage/harness error,
# 65 an arm does not speak the A/B harness (e.g. a baseline older than ADR 0014).
set -u
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
BASELINE="" CANDIDATE="" OUT="" PAIRS=24 MAX_PAIRS=60 WARMUP=2 SEED=20261214 HIDDEN=0
while [ $# -gt 0 ]; do
    case "$1" in
        --baseline) BASELINE=$2; shift 2 ;;
        --candidate) CANDIDATE=$2; shift 2 ;;
        --out) OUT=$2; shift 2 ;;
        --pairs) PAIRS=$2; shift 2 ;;
        --max-pairs) MAX_PAIRS=$2; shift 2 ;;
        --warmup) WARMUP=$2; shift 2 ;;
        --seed) SEED=$2; shift 2 ;;
        --hidden) HIDDEN=1; shift ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
done
[ -d "$BASELINE" ] && [ -d "$CANDIDATE" ] && [ -n "$OUT" ] || {
    echo "usage: gate-ab.sh --baseline APP --candidate APP --out DIR [--pairs N] [--max-pairs N] [--warmup N] [--seed S] [--hidden]" >&2
    exit 2
}
STATS="$ROOT/scripts/gate_ab_stats.py"
mkdir -p "$OUT"
RUNS="$OUT/runs.jsonl"
: > "$RUNS"

exe_sha() {
    shasum -a 256 "$1/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$1/Contents/Info.plist")" | cut -d' ' -f1
}
{
    echo "baseline=$BASELINE sha256=$(exe_sha "$BASELINE")"
    echo "candidate=$CANDIDATE sha256=$(exe_sha "$CANDIDATE")"
    echo "pairs=$PAIRS max_pairs=$MAX_PAIRS warmup=$WARMUP seed=$SEED hidden=$HIDDEN"
} | tee "$OUT/arms.txt"

# One repetition: the quick Settings run of APP, appended to runs.jsonl. Returns 0 when a
# GATE_AB record was produced, 1 when the run was invalid (it is retried once), 65 when the app
# does not speak the A/B harness.
rep() {
    pair=$1 arm=$2 order=$3 warm=$4 app=$5
    d="$OUT/reps/$pair-$arm"
    rm -rf "$d"; mkdir -p "$d/data"
    if [ "$HIDDEN" = 1 ]; then set -- --hidden; else set -- --user-approved-away "${GLANCE_USER_APPROVED_AWAY:-}" --quiet-done; fi
    GLANCE_GATE_AB=1 GLANCE_GATE_APP="$app" GLANCE_GATE_OUT="$d/gate.log" GLANCE_DATA_DIR="$d/data" \
        GLANCE_GATE_APP_PID="$d/app-pid" GLANCE_GATE_ARTIFACTS="$d/artifacts" \
        "$ROOT/scripts/gate-settings.sh" "$@" > "$d/out.txt" 2>&1
    line=$(grep -h '^GATE_AB {' "$d/gate.log" 2>/dev/null | tail -1)
    if [ -z "$line" ]; then
        if grep -q 'GATE_AB_INVALID' "$d/gate.log" 2>/dev/null; then return 1; fi
        if grep -q 'GATE start' "$d/gate.log" 2>/dev/null; then return 65; fi
        return 1
    fi
    python3 - "$pair" "$arm" "$order" "$warm" "${line#GATE_AB }" >> "$RUNS" <<'PY'
import json, sys
pair, arm, order, warm, metrics = sys.argv[1:6]
print(json.dumps({"pair": int(pair), "arm": arm, "order": int(order),
                  "warmup": warm == "1", "metrics": json.loads(metrics)}))
PY
}

run_pair() {
    pair=$1 warm=$2 first=$3
    if [ "$first" = candidate ]; then
        set -- candidate "$CANDIDATE" baseline "$BASELINE"
    else
        set -- baseline "$BASELINE" candidate "$CANDIDATE"
    fi
    order=0
    while [ $# -gt 0 ]; do
        arm=$1 app=$2; shift 2
        rep "$pair" "$arm" "$order" "$warm" "$app"; rc=$?
        if [ "$rc" = 1 ]; then
            echo "pair $pair $arm: invalid run, retrying once"
            rep "$pair" "$arm" "$order" "$warm" "$app"; rc=$?
        fi
        if [ "$rc" = 65 ]; then
            echo "$arm ($app) does not emit GATE_AB: it predates the A/B harness (ADR 0014)" >&2
            exit 65
        fi
        [ "$rc" = 0 ] || echo "pair $pair $arm: no record after a retry (pair dropped for its metrics)"
        order=$((order + 1))
    done
}

total=$((WARMUP + MAX_PAIRS))
python3 "$STATS" order --pairs "$total" --seed "$SEED" > "$OUT/order.jsonl" || exit 2
first_of() { sed -n "$(($1 + 1))p" "$OUT/order.jsonl" | python3 -c 'import json,sys; print(json.load(sys.stdin)["first"])'; }

i=0
target=$((WARMUP + PAIRS))
while :; do
    while [ "$i" -lt "$target" ]; do
        warm=0; [ "$i" -lt "$WARMUP" ] && warm=1
        run_pair "$i" "$warm" "$(first_of "$i")"
        echo "pair $i done (warmup=$warm)"
        i=$((i + 1))
    done
    python3 "$STATS" verdict --in "$RUNS" --out "$OUT/verdict.json" --seed "$SEED" --max-pairs "$MAX_PAIRS"
    rc=$?
    if [ "$rc" = 75 ] && [ "$target" -lt "$total" ]; then
        echo "inconclusive at $((target - WARMUP)) pairs: extending once to $MAX_PAIRS (ADR 0014)"
        target=$total
        continue
    fi
    exit "$rc"
done
