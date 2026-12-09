#!/bin/sh
# Hidden-tier soak: alternate a fresh matrix (four separate sessions) with a chained matrix
# (one session). Every run starts a fresh test app; no canaries. Hidden only, test build only.
# Stops each session, keeps the front app that was present at the start, and writes per-run JSON
# plus a summary. It never launches or activates any user app.
#
# A run whose only unexpected failures are `real_cursor_unchanged` / `front_app_unchanged` with
# `attribution=user` from the listen-only detector is invalid, not a pass and not a failure. It is
# kept, another run is added, and the ten valid runs are what the Gate proves. A whole chained run
# is invalid when any one scenario in it is disturbed: the chained run is one session and one
# proof, so keeping it would mix a disturbed scenario with clean ones. Any other failure (a
# product or harness check, an unnameable typed failure, a crash exit, or user attribution from
# the HIDIdleTime fallback) fails the soak at once. Without the detector, user attribution is not
# proof and the old strict rule applies.
#
# Two invalid runs are allowed. The third ends the soak as environment (exit 75), the same
# three-attempt cap the runner uses for one stage; it never becomes a pass.
#
# Usage: scripts/vsession-soak.sh [runs]   (default 100; even runs are fresh, odd chained)
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
# shellcheck source=scripts/evidence-archive.sh
. "$ROOT/scripts/evidence-archive.sh"
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
S=${VSESSION_SCENARIO:-"$ROOT/tools/vsession/build/vsession-scenario"}
APP=${VSESSION_FIXED:?VSESSION_FIXED is required (the fixed .dev test app path)}
RUNS=${1:-100}
MODE=${VSESSION_SOAK_MODE:-alternate}
# Two invalid runs are allowed; the third ends the soak as environment.
MAX_INVALID=${VSESSION_SOAK_MAX_INVALID:-2}
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
[ "$BID" != "com.heyimteee.glance" ] || { echo "refusing production bundle id" >&2; exit 64; }
case "$APP" in /Applications/*) echo "refusing production path" >&2; exit 64;; esac
[ -x "$V" ] && [ -x "$S" ] || { echo "missing harness binaries" >&2; exit 1; }
# ADR 0013: the soak owns one session slot (VSESSION_SLOT, default 0). Sessions in other
# slots are untouched; this slot's pointer at startup is the baseline a leaked run is
# judged against, so cleanup can never stop a session that predates the soak.
SLOT=${VSESSION_SLOT:-0}
case "$SLOT" in 0|1|2|3) ;; *) echo "invalid VSESSION_SLOT $SLOT; expected 0...3" >&2; exit 64 ;; esac
SLOT_POINTER="$HOME/Library/Caches/glance-vsession/current-$SLOT"
SOAK_BASELINE_TARGET=""
if [ -s "$SLOT_POINTER" ]; then
    SOAK_BASELINE_TARGET=$(cat "$SLOT_POINTER")
fi
export VSESSION_SLOT="$SLOT"
if [ -n "${VSESSION_SOAK_OUT:-}" ]; then
    OUT=$VSESSION_SOAK_OUT
else
    OUT=$(evidence_new_run hidden soak)
fi
mkdir -p "$OUT"
VALID_FILES="$OUT/valid-files.txt"
INVALID_RUNS_FILE="$OUT/invalid-runs.txt"
: > "$VALID_FILES"
: > "$INVALID_RUNS_FILE"

# The detector is the only authority for user attribution. An env path that does not exist (or
# no path at all) keeps today's strict rule: every failure is a failure.
DETECTOR_OK=0
if [ -n "${GLANCE_USER_INPUT_WATCH:-}" ] && [ -f "${GLANCE_USER_INPUT_WATCH}" ]; then
    DETECTOR_OK=1
fi

cleanup() {
    if [ -s "$SLOT_POINTER" ]; then
        target=$(cat "$SLOT_POINTER")
        if [ -n "$target" ] && [ "$target" != "$SOAK_BASELINE_TARGET" ]; then
            "$V" stop --session "$target" >/dev/null 2>&1 || true
        fi
    fi
}
trap cleanup EXIT INT TERM
RUN_LEAK=0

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
    RUN_LEAK=0
    RUN_FOCUS=$(focus)
    export VSESSION_BASELINE_FRONT_PID=$(printf '%s' "$RUN_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_pid"])')
    export VSESSION_BASELINE_FRONT_BUNDLE=$(printf '%s' "$RUN_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_bundle"])')
    export VSESSION_BASELINE_FRONT=$(printf '%s' "$RUN_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front"])')
    echo "--- run $tag" | tee -a "$OUT/progress.log"
    set +e
    "$@" > "$OUT/$tag.txt" 2>&1
    rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        echo "run $tag failed rc=$rc" | tee -a "$OUT/progress.log"
    fi
    if [ ! -s "$OUT/$tag.txt" ]; then
        echo "run $tag produced empty output" | tee -a "$OUT/progress.log"
    fi
    # Stop only the session this run started (its run dir is in the scenario JSON), and
    # judge leaks against this soak's own slot pointer, never the shared slot-0 pointer.
    RUN_DIR=$(python3 - "$OUT/$tag.txt" 2>/dev/null <<'PY' || true
import json, sys
from pathlib import Path
text = Path(sys.argv[1]).read_text(errors="ignore")
at = text.find("\n{\n")
if at < 0:
    at = text.find("{\n")
session = ""
if at >= 0:
    try:
        data = json.loads(text[at:])
        if isinstance(data, dict):
            session = data.get("session") or ""
    except Exception:
        session = ""
print(session)
PY
)
    if [ -n "$RUN_DIR" ]; then
        "$V" stop --session "$RUN_DIR" >/dev/null 2>&1 || true
    fi
    if [ -s "$SLOT_POINTER" ]; then
        POINTEE=$(cat "$SLOT_POINTER")
        if { [ -n "$RUN_DIR" ] && [ "$POINTEE" = "$RUN_DIR" ]; } || \
           { [ -z "$RUN_DIR" ] && [ "$POINTEE" != "$SOAK_BASELINE_TARGET" ]; }; then
            RUN_LEAK=1
            echo "run $tag left a slot-$SLOT session" | tee -a "$OUT/progress.log"
            "$V" stop --session "$POINTEE" >/dev/null 2>&1 || true
        fi
    fi
    return "$rc"
}

# valid | invalid | product ...
classify_run() {
    file=$1
    rc=$2
    if [ "$RUN_LEAK" -eq 1 ]; then
        echo "product current-session"
        return
    fi
    if [ ! -s "$file" ]; then
        echo "product empty"
        return
    fi
    kind=$(python3 - "$file" <<'PY'
import json, sys
from pathlib import Path
text = Path(sys.argv[1]).read_text(errors="ignore")
at = text.find("\n{\n")
if at < 0:
    at = text.find("{\n")
if at < 0:
    print("product no-json")
    raise SystemExit
try:
    data = json.loads(text[at:])
except Exception as error:
    print(f"product unparsable:{error}")
    raise SystemExit
scenarios = data.get("scenarios", [data])
if not scenarios:
    print("product empty-run")
    raise SystemExit
failed = []
for scenario in scenarios:
    checks = scenario.get("checks")
    if not isinstance(checks, list) or not checks:
        # A run that names no check cannot prove what failed, and must never read as valid.
        print(f"product no-checks:{scenario.get('scenario', '?')}")
        raise SystemExit
    scenario_failed = [check for check in checks if not check.get("ok")]
    reported = int(scenario.get("fail", 0))
    if reported != len(scenario_failed):
        # The failure counter and the named checks disagree; never let the run count as valid.
        print(f"product fail-count:{scenario.get('scenario', '?')} "
              f"reported={reported} named={len(scenario_failed)}")
        raise SystemExit
    for check in scenario_failed:
        detail = check.get("detail") or {}
        failed.append((scenario.get("scenario", "?"), check.get("id", "?"),
                       detail.get("attribution"), detail.get("user_input_source")))
if not failed:
    print("valid")
    raise SystemExit
safety = {"real_cursor_unchanged", "front_app_unchanged"}
if all(check_id in safety and attribution == "user" and source == "detector"
       for _, check_id, attribution, source in failed):
    print("invalid")
    raise SystemExit
print("product " + ",".join(f"{scenario}:{check_id}"
                            for scenario, check_id, _, _ in failed))
PY
)
    if [ "$kind" = "valid" ]; then
        if [ "$rc" -ne 0 ]; then
            echo "product exit-$rc"
            return
        fi
        echo valid
        return
    fi
    if [ "$kind" = "invalid" ]; then
        if [ "$rc" -ne 1 ]; then
            # The scenario exits 1 when checks fail. Any other status is a crash, a signal or a
            # contradiction, and a crash is not user input.
            echo "product exit-$rc"
            return
        fi
        if [ "$DETECTOR_OK" -ne 1 ]; then
            echo "product user-input-without-detector"
            return
        fi
        echo invalid
        return
    fi
    echo "$kind"
}

invalid_runs=0
valid_runs=0
next_run=0
start_seconds=$(date +%s)

while [ "$valid_runs" -lt "$RUNS" ]; do
    next_run=$((next_run + 1))
    iteration_invalid=0
    iteration_tags=""
    shape=chained
    if [ "$MODE" != "chained" ] && [ $((next_run % 2)) -eq 0 ]; then
        shape=fresh
    fi
    if [ "$shape" = "chained" ]; then
        tag="$next_run-chain"
        if run_one "$tag" "$S" chain --app "$APP" --no-settings-qa \
            --id "soak-$tag"; then rc=0; else rc=$?; fi
        kind=$(classify_run "$OUT/$tag.txt" "$rc")
        case "$kind" in
            valid)
                echo "$tag" >> "$VALID_FILES"
                valid_runs=$((valid_runs + 1))
                ;;
            invalid)
                iteration_invalid=1
                iteration_tags="$tag"
                ;;
            *)
                echo "SOAK FAIL run=$tag $kind" >&2
                exit 1
                ;;
        esac
    else
        for sc in hidden-flow reg027 reg076 menu-settings; do
            tag="$next_run-fresh-$sc"
            if run_one "$tag" "$S" "$sc" --app "$APP" --no-settings-qa \
                --id "soak-$tag"; then rc=0; else rc=$?; fi
            kind=$(classify_run "$OUT/$tag.txt" "$rc")
            case "$kind" in
                valid) iteration_tags="$iteration_tags $tag" ;;
                invalid)
                    iteration_invalid=1
                    iteration_tags="$iteration_tags $tag"
                    ;;
                *)
                    echo "SOAK FAIL run=$tag $kind" >&2
                    exit 1
                    ;;
            esac
        done
        if [ "$iteration_invalid" -eq 0 ]; then
            for tag in $iteration_tags; do echo "$tag" >> "$VALID_FILES"; done
            valid_runs=$((valid_runs + 1))
        fi
    fi
    if [ "$iteration_invalid" -eq 1 ]; then
        invalid_runs=$((invalid_runs + 1))
        echo "invalid user run $next_run (${iteration_tags# })" | tee -a "$OUT/progress.log"
        echo "invalid $next_run ${iteration_tags# }" >> "$INVALID_RUNS_FILE"
        if [ "$invalid_runs" -gt "$MAX_INVALID" ]; then
            elapsed=$(( $(date +%s) - start_seconds ))
            if [ "$valid_runs" -gt 0 ]; then
                per_run=$((elapsed / valid_runs))
            else
                per_run=30
            fi
            [ "$per_run" -gt 0 ] || per_run=1
            remaining=$((RUNS - valid_runs))
            minutes=$(( (remaining * per_run + 59) / 60 ))
            [ "$minutes" -ge 1 ] || minutes=1
            echo "SOAK ABORT: real user input disturbed $invalid_runs runs (two repeats allowed); leave the mouse alone for a minute and rerun; about $minutes minutes remain" >&2
            exit 75
        fi
    fi
    if [ $((next_run % 10)) -eq 0 ]; then
        focus >/dev/null
    fi
done
focus >/dev/null

summary=$(python3 - "$OUT" "$RUNS" "$invalid_runs" "$VALID_FILES" <<'PY'
import json, sys
from pathlib import Path
out = Path(sys.argv[1]); runs = int(sys.argv[2]); invalid = int(sys.argv[3])
valid_files = [line.strip() for line in Path(sys.argv[4]).read_text().splitlines() if line.strip()]
total_checks = 0; flake_runs = 0; failed = {}
fresh = set(); chain = 0
for tag in valid_files:
    path = out / f"{tag}.txt"
    text = path.read_text(errors="ignore")
    at = text.find("\n{\n")
    if at < 0:
        at = text.find("{\n")
    try:
        data = json.loads(text[at:])
    except Exception as error:
        flake_runs += 1
        failed[f"{path.name}:unparsable"] = 1
        continue
    scenarios = data.get("scenarios", [data])
    if not scenarios:
        flake_runs += 1
        failed[f"{path.name}:empty-run"] = 1
        continue
    if tag.endswith("-chain"):
        chain += 1
    elif "-fresh-" in tag:
        fresh.add(tag.split("-fresh-", 1)[0])
    for scenario in scenarios:
        total_checks += int(scenario.get("pass", 0)) + int(scenario.get("fail", 0))
        named = 0
        for check in scenario.get("checks", []):
            if not check.get("ok"):
                named += 1
                flake_runs += 1
                ident = f"{scenario.get('scenario', '?')}:{check.get('id')}"
                failed[ident] = failed.get(ident, 0) + 1
                print(f"FLAKE run={tag} id={ident}")
        reported = int(scenario.get("fail", 0))
        if reported > named:
            # A valid file must name every failure it reports. This is the last line of defence:
            # classify_run refuses such a run, so a summary can never say flake_runs=0 for it.
            flake_runs += reported - named
            ident = f"{scenario.get('scenario', '?')}:unattributed-failures"
            failed[ident] = failed.get(ident, 0) + reported - named
            print(f"FLAKE run={tag} id={ident} count={reported - named}")
print(f"SOAK runs={runs} fresh_matrices={len(fresh)} chained={chain} "
      f"checks={total_checks} flake_runs={flake_runs} invalid_user_runs={invalid}")
for ident, count in sorted(failed.items()):
    print(f"FLAKE_ID count={count} id={ident}")
PY
)
echo "$summary"
case "$summary" in
    *"flake_runs=0"*) ;;
    *) exit 1 ;;
esac
if [ "$valid_runs" -ne "$RUNS" ]; then
    echo "soak failed: $valid_runs of $RUNS valid runs" >&2
    exit 1
fi
echo "soak artifacts: $OUT"
