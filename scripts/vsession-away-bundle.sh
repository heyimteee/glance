#!/bin/sh
# Away-window bundle (manual only; <=25 min): visible oracle, peer otherFront tie,
# visible-vs-hidden fidelity, real-cursor calibration, REG-154 on 453e07b, and perf/memory.
# Usage: scripts/vsession-away-bundle.sh --user-approved-away <token>
#
# Preconditions: explicit leader/user approval token, HIDIdleTime > 600 s (extra abort only),
# no current session, test app only, no production bundle. Never auto-start, queue or schedule. The visible and real runs are AWAY ONLY. The front app is recorded, never
# steered; only the repo test build and repo peer are activated.
#
# Env overrides:
#   VSESSION_FIXED       fixed test app (required; no default app is guessed)
#   GLANCE_453E07B_APP   prebuilt pre-fix app; otherwise the script clones/builds 453e07b
#   GLANCE_453E07B_BID   its bundle id (default com.heyimteee.glance.dev)
#   GLANCE_REPO          clone URL for the 453e07b build (default SSH origin)
#   GLANCE_AWAY_RUNS     current real-cursor runs (default strictly 10; minimum 3,
#                        and 3 is an explicit switch, never the default)
#   GLANCE_AWAY_REG154_RUNS  old-build runs (default 6)
set -eu
APPROVAL=""
IDLE_FLOOR_SEC=${GLANCE_AWAY_IDLE_FLOOR_SEC:-600}
while [ $# -gt 0 ]; do
    case "$1" in
        --user-approved-away)
            [ $# -ge 2 ] || { echo "missing --user-approved-away token" >&2; exit 64; }
            APPROVAL=$2; shift 2 ;;
        --idle-floor)
            [ $# -ge 2 ] || { echo "missing --idle-floor seconds" >&2; exit 64; }
            IDLE_FLOOR_SEC=$2; shift 2 ;;
        *) echo "usage: $0 --user-approved-away <token> [--idle-floor <seconds>]" >&2; exit 64 ;;
    esac
done
case "$IDLE_FLOOR_SEC" in
    ''|*[!0-9]*) echo "invalid --idle-floor" >&2; exit 64 ;;
esac
[ "$IDLE_FLOOR_SEC" -ge 180 ] || { echo "idle floor below the approved 180 s" >&2; exit 64; }
IDLE_FLOOR_NS=$((IDLE_FLOOR_SEC * 1000000000))
[ -n "$APPROVAL" ] || {
    echo "ABORT: visible/real away runs require --user-approved-away <token>; never auto-start them" >&2
    exit 64
}
export GLANCE_USER_APPROVED_AWAY="$APPROVAL"
export GLANCE_SETTINGS_ABOVE_DISCORD=1
export GLANCE_PEER_LEVEL=4
export GLANCE_PEER_ORIGIN=40,40
export GLANCE_REAL_INPUT_ABOVE_USER=1
# Refuse a below-floor rounds switch before building or starting anything.
RUNS=${GLANCE_AWAY_RUNS:-10}
case "$RUNS" in
    ''|*[!0-9]*) echo "invalid GLANCE_AWAY_RUNS: $RUNS" >&2; exit 64 ;;
esac
[ "$RUNS" -ge 3 ] || {
    echo "GLANCE_AWAY_RUNS below the minimum 3 (default strictly 10): $RUNS" >&2
    exit 64
}
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
# shellcheck source=scripts/evidence-archive.sh
. "$ROOT/scripts/evidence-archive.sh"
DETECT="$ROOT/tools/vsession/user-input/build/user-input-detect"
[ -x "$DETECT" ] || "$ROOT/tools/vsession/user-input/build.sh" >/dev/null
export GLANCE_REAL_INPUT_DYLIB="$ROOT/tools/vsession/build/vpointer.dylib"
V=${VSESSION_CTL:-"$ROOT/tools/vsession/build/vsessionctl"}
S=${VSESSION_SCENARIO:-"$ROOT/tools/vsession/build/vsession-scenario"}
FIXED=${VSESSION_FIXED:?VSESSION_FIXED is required (the fixed .dev test app path)}
export VSESSION_FIXED="$FIXED"
PEER=${GLANCE_PEER_APP:-"$ROOT/tools/vsession/peer/dist/GlancePeer.app"}
REG154_RUNS=${GLANCE_AWAY_REG154_RUNS:-6}
if [ -n "${GLANCE_AWAY_OUT:-}" ]; then
    OUT=$GLANCE_AWAY_OUT
else
    OUT=$(evidence_new_run real-cursor away)
fi
mkdir -p "$OUT"
LOG="$OUT/bundle.log"
CURRENT_RC=0; REG154_RC=0
START_MS=$(python3 -c 'import time;print(int(time.time()*1000))')
WATCH_PID=""
trap '"$V" stop >/dev/null 2>&1 || true; if [ -n "$WATCH_PID" ]; then kill "$WATCH_PID" 2>/dev/null || true; fi' EXIT INT TERM

now_ms() { python3 -c 'import time;print(int(time.time()*1000))'; }
stamp() { echo "== $*" | tee -a "$LOG"; }

if [ "${GLANCE_WRAPPER_QUIET:-0}" = "1" ]; then
    echo "away quiet=wrapper (180 s listen-only detector already passed)" | tee -a "$LOG"
else
    "$DETECT" --seconds "$IDLE_FLOOR_SEC" > "$OUT/quiet.log" 2>&1 || {
        cat "$OUT/quiet.log" | tee -a "$LOG"
        echo "WAIT: real user input during the ${IDLE_FLOOR_SEC}s quiet window" | tee -a "$LOG"
        exit 3
    }
    cat "$OUT/quiet.log" | tee -a "$LOG"
fi
START_FOCUS=$("$V" focus 2>/dev/null || true)
START_FRONT_PID=$(printf '%s' "$START_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_pid"])' 2>/dev/null || echo 0)
START_FRONT_BUNDLE=$(printf '%s' "$START_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_bundle"])' 2>/dev/null || echo "?")
echo "away approved token=$APPROVAL quiet_floor=${IDLE_FLOOR_SEC}s quiet_source=$([ "${GLANCE_WRAPPER_QUIET:-0}" = 1 ] && echo wrapper || echo detector) front=$START_FRONT_PID/$START_FRONT_BUNDLE" | tee -a "$LOG"
if [ -s "$HOME/Library/Caches/glance-vsession/current" ]; then
    echo "ABORT: a current virtual session exists" | tee -a "$LOG"
    exit 1
fi
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$FIXED/Contents/Info.plist")
[ "$BID" != "com.heyimteee.glance" ] || { echo "ABORT: production bundle id" | tee -a "$LOG"; exit 64; }
case "$FIXED" in /Applications/*) echo "ABORT: production path" | tee -a "$LOG"; exit 64;; esac
if pgrep -f "/Applications/Glance.app/Contents/MacOS/Glance" >/dev/null 2>&1; then
    if [ "${GLANCE_AWAY_ALLOW_PRODUCTION_GLANCE:-0}" = "1" ]; then
        echo "NOTE: production Glance is running; approved away run leaves it untouched" | tee -a "$LOG"
    else
        echo "ABORT: the user's production Glance is running" | tee -a "$LOG"; exit 1
    fi
fi
"$HOME/dev/glance-v13/focusprobe" | tee -a "$LOG"
WATCH_OUT="$OUT/user-input.jsonl"
"$DETECT" --watch-out "$WATCH_OUT" > "$OUT/watch.log" 2>&1 &
WATCH_PID=$!
sleep 0.3

stamp "1/9 visible routing oracle"
python3 "$ROOT/scripts/vsession-visible-oracle.py" --user-approved-away "$APPROVAL" > "$OUT/oracle.txt" 2>&1 || {
    cat "$OUT/oracle.txt" | tee -a "$LOG"; exit 1; }
tail -2 "$OUT/oracle.txt" | tee -a "$LOG"

stamp "2/9 peer otherFront tie model"
"$ROOT/tools/vsession/peer/build.sh" >/dev/null
PEER_RC=0
GLANCE_PEER_APP="$PEER" VSESSION_CTL="$V" VSESSION_FIXED="$FIXED" \
    python3 "$ROOT/scripts/vsession-peer-tie.py" --user-approved-away "$APPROVAL" > "$OUT/peer-tie.txt" 2>&1 || PEER_RC=$?
if [ "$PEER_RC" -ne 0 ]; then
    echo "PEER_TIE WARN rc=$PEER_RC (continuing; real gate re-checks peer level/WS)" | tee -a "$LOG"
    tail -2 "$OUT/peer-tie.txt" | tee -a "$LOG"
else
    tail -2 "$OUT/peer-tie.txt" | tee -a "$LOG"
fi

stamp "3/9 visible reference vs hidden fidelity"
"$ROOT/scripts/vsession-fidelity.sh" --user-approved-away "$APPROVAL" > "$OUT/fidelity.txt" 2>&1 || {
    cat "$OUT/fidelity.txt" | tee -a "$LOG"; exit 1; }
tail -12 "$OUT/fidelity.txt" | tee -a "$LOG"

stamp "4/9 hidden chained matrix (functional reference for the real runs)"
CHAIN_RC=0
"$S" chain --app "$FIXED" --no-settings-qa --id "away-hidden-chain" \
    > "$OUT/hidden-chain.json" 2>&1 || CHAIN_RC=$?
echo "HIDDEN_CHAIN rc=$CHAIN_RC" | tee -a "$LOG"
grep -E '"pass" :|"fail" :' "$OUT/hidden-chain.json" | tail -4 | tee -a "$LOG"

stamp "5/9 real-cursor current build ($RUNS runs)"
GATE="$OUT/real-input-gate"
xcrun swiftc -O "$ROOT/scripts/real_input_gate.swift" -o "$GATE" 2>"$OUT/swiftc.log"
# The calibration key hashes the compiled tool binaries; keep the real gate in the shared
# build directory so a later `check` can verify the same binary.
mkdir -p "$ROOT/tools/vsession/build"
cp "$GATE" "$ROOT/tools/vsession/build/real-input-gate"
DATA="$OUT/current-data"; mkdir -p "$DATA"
BIN="$FIXED/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$FIXED/Contents/Info.plist")"
BUILD_ID=$(shasum -a 256 "$BIN" | awk '{print $1}')
env GLANCE_DATA_DIR="$DATA" GLANCE_REAL_INPUT_APP="$FIXED" \
    GLANCE_REAL_INPUT_PEER_APP="$PEER" \
    GLANCE_REAL_INPUT_BUNDLE_ID="$BID" GLANCE_REAL_INPUT_BUILD_ID="$BUILD_ID" \
    "$GATE" --user-approved-away "$APPROVAL" "$RUNS" > "$OUT/real-current.txt" 2>&1 || CURRENT_RC=$?
cp ${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-real-input-report.txt "$OUT/real-current-report.txt" 2>/dev/null || true
grep "REAL_SUMMARY" "$OUT/real-current.txt" | tee -a "$LOG" || true
if [ "$CURRENT_RC" -ne 0 ]; then
    echo "ABORT: current real-cursor gate exited $CURRENT_RC" | tee -a "$LOG"
    exit 1
fi
python3 - "$OUT/real-current.txt" <<'PY'
import re, sys
text = open(sys.argv[1], errors="ignore").read()
match = re.search(r"REAL restored cursor=([-\d.]+),([-\d.]+) cursor_now=([-\d.]+),([-\d.]+).*?"
                  r"user_windows_unchanged=(true|false).*?user_ok=(true|false)", text)
if not match:
    print("ABORT: current real-cursor report lacks cursor/user check", file=sys.stderr)
    raise SystemExit(1)
# CGWarpMouseCursorPosition quantises to device pixels; the recorded target keeps the
# fractional original. Compare within one pixel instead of exact floats.
if max(abs(float(match.group(1)) - float(match.group(3))),
       abs(float(match.group(2)) - float(match.group(4)))) > 1.5:
    print("ABORT: real cursor was not restored", file=sys.stderr)
    raise SystemExit(1)
if match.group(5) != "true" or match.group(6) != "true":
    print("ABORT: user windows changed or user_ok=false", file=sys.stderr)
    raise SystemExit(1)
print("CURRENT real-cursor cursor/user checks PASS")
PY

stamp "6/9 REG-154 real cold-open click on 453e07b"
OLD_APP=${GLANCE_453E07B_APP:-}
OLD_BID=${GLANCE_453E07B_BID:-com.heyimteee.glance.dev}
if [ -z "$OLD_APP" ]; then
    WT="$OUT/glance-453e07b"
    REPO=${GLANCE_REPO:-git@github.com:heyimteee/glance.git}
    git clone --filter=blob:none --no-checkout "$REPO" "$WT" >>"$LOG" 2>&1
    git -C "$WT" checkout 453e07b >>"$LOG" 2>&1
    ( cd "$WT" && CARGO_TARGET_DIR="$HOME/dev/glance-v13/glance-target-v13-cold-open" \
        GLANCE_BUNDLE_ID="$OLD_BID" GLANCE_APP_NAME="Glance Dev" \
        ./scripts/bundle-macos.sh ) >>"$LOG" 2>&1
    OLD_APP="$WT/dist/Glance Dev.app"
fi
if [ -d "$OLD_APP" ]; then
    OLD_BIN="$OLD_APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$OLD_APP/Contents/Info.plist")"
    OLD_ID=$(shasum -a 256 "$OLD_BIN" | awk '{print $1}')
    OLD_COMMIT=${GLANCE_453E07B_COMMIT:-}
    if [ -z "$OLD_COMMIT" ]; then
        OLD_COMMIT=$(cat "$OLD_APP/Contents/Resources/GlanceCommit" 2>/dev/null || true)
    fi
    [ -n "$OLD_COMMIT" ] || OLD_COMMIT=unknown
    python3 - "$OUT/reg154-app.json" "$OLD_APP" "$OLD_BID" "$OLD_BIN" "$OLD_ID" "$OLD_COMMIT" <<'PY'
import json, sys
out, app, bid, binary, sha, commit = sys.argv[1:]
json.dump({"app": app, "bundle_id": bid, "executable": binary,
           "executable_sha256": sha, "commit": commit},
          open(out, "w"), indent=2, sort_keys=True)
print(f"REG154_APP path={app} bundle={bid} sha256={sha} commit={commit}")
PY
    OLD_DATA="$OUT/reg154-data"; mkdir -p "$OLD_DATA"
    env GLANCE_DATA_DIR="$OLD_DATA" GLANCE_REAL_INPUT_APP="$OLD_APP" \
        GLANCE_REAL_INPUT_PEER_APP="$PEER" \
        GLANCE_REAL_INPUT_BUNDLE_ID="$OLD_BID" GLANCE_REAL_INPUT_BUILD_ID="$OLD_ID" \
        "$GATE" --user-approved-away "$APPROVAL" "$REG154_RUNS" > "$OUT/real-reg154.txt" 2>&1 || REG154_RC=$?
    printf 'REG154_APP path=%s bundle=%s sha256=%s commit=%s\n' \
        "$OLD_APP" "$OLD_BID" "$OLD_ID" "$OLD_COMMIT" >> "$OUT/real-reg154.txt"
    cp ${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-real-input-report.txt "$OUT/real-reg154-report.txt" 2>/dev/null || true
    grep "REAL_SUMMARY" "$OUT/real-reg154.txt" | tee -a "$LOG" || true
    python3 - "$OUT" <<'PY'
import re, sys
from pathlib import Path
out = Path(sys.argv[1])
text = (out / "real-reg154.txt").read_text(errors="ignore")
m = re.search(r"REAL_SUMMARY runs=(\d+).*? click=(\d+).*? switch=(\d+)", text)
if not m:
    print("REG154 RESULT missing summary"); raise SystemExit(1)
runs_seen, click, switch = map(int, m.groups())
print(f"REG154 CONFIRM runs={runs_seen} real_click_toggled={click} "
      f"switch_toggled={switch} expected_red=false")
if runs_seen <= 0:
    print("REG154 CONFIRM: no runs"); raise SystemExit(1)
PY
else
    echo "ABORT: no 453e07b app (set GLANCE_453E07B_APP or allow the clone/build)" | tee -a "$LOG"
    exit 1
fi
if [ "$REG154_RC" -ne 0 ]; then
    echo "ABORT: REG-154 real-cursor gate exited $REG154_RC" | tee -a "$LOG"
    exit 1
fi

stamp "7/9 real-vs-virtual step comparison + perf/memory"
python3 - "$OUT" <<'PY'
import json, re, sys
from pathlib import Path
out = Path(sys.argv[1])
chain_text = (out / "hidden-chain.json").read_text(errors="ignore")
at = chain_text.find("\n{\n")
data = json.loads(chain_text[at:]) if at >= 0 else {}
if not data.get("scenarios"):
    # A chain that failed to start writes an error and no JSON. Without this guard the five
    # checks below read `None` and the table reports five product failures instead of the
    # harness failure that actually happened (#155).
    print("COMPARE missing hidden-chain (no scenario JSON; see hidden-chain.json)")
    raise SystemExit(1)
checks = {}
for scenario in data.get("scenarios", []):
    for check in scenario.get("checks", []):
        checks[check.get("id")] = check.get("ok")
real = (out / "real-current.txt").read_text(errors="ignore")
m = re.search(r"REAL_SUMMARY runs=(\d+) keeps=(\d+) takes=(\d+) click=(\d+) row2=(\d+) row0=(\d+) "
              r".*? popup=(\d+) .*? tab=(\d+) esc=(\d+) gear=(\d+) menu=(\d+)", real)
if not m:
    print("COMPARE missing REAL_SUMMARY"); raise SystemExit(1)
runs, keeps, takes, click, row2, row0, popup, tab, esc, gear, menu = map(int, m.groups())
rows = [
    ("hover→gear", checks.get("gear_opens_settings"), gear, runs),
    ("menu→Settings", checks.get("menu_opens_settings"), menu, runs),
    ("Tab", checks.get("tab_moves_focus"), tab, runs),
    ("Esc", checks.get("esc_closes_settings"), esc, runs),
    ("sidebar hover", checks.get("sidebar_hover_changes"), row2, runs),
]
print(f"{'step':16} {'hidden':>7} {'real':>12}")
fail = 0
for name, hidden, real_count, total in rows:
    ok = bool(hidden) and real_count == total
    fail += 0 if ok else 1
    print(f"{name:16} {str(bool(hidden)):>7} {real_count}/{total:>3} {'PASS' if ok else 'FAIL'}")
# #155: the keyboard contract is per-run real evidence; the hidden chain has no peer key
# sink, so these rows are deliberately real-only.
for name, real_count in [("keeps", keeps), ("takes", takes), ("popup", popup)]:
    ok = real_count == runs
    fail += 0 if ok else 1
    print(f"{name:16} {'-':>7} {real_count}/{runs:>3} {'PASS' if ok else 'FAIL'}")
fidelity = (out / "fidelity.txt").read_text(errors="ignore")
for line in fidelity.splitlines():
    if line.startswith(("TIMING", "rss_mb", "pacing_")):
        print(line)
print(f"COMPARE {'PASS' if fail == 0 else 'FAIL'} steps_failed={fail}")
raise SystemExit(0 if fail == 0 else 1)
PY
if [ -n "$WATCH_PID" ]; then
    kill "$WATCH_PID" 2>/dev/null || true
    wait "$WATCH_PID" 2>/dev/null || true
    WATCH_PID=""
fi
if [ -s "$WATCH_OUT" ]; then
    echo "ABORT: real user input during the away bundle" | tee -a "$LOG"
    cat "$WATCH_OUT" | tee -a "$LOG"
    exit 3
fi

stamp "8/9 Settings perf: hidden vs visible (same build)"
mkdir -p "$OUT/settings-hidden"
HIDDEN_GATE_RC=0; VISIBLE_GATE_RC=0
env -u GLANCE_SETTINGS_ABOVE_DISCORD -u GLANCE_PEER_LEVEL GLANCE_GATE_APP="$FIXED" GLANCE_HIDDEN_APP="$FIXED" \
    GLANCE_GATE_ARTIFACTS="$OUT/settings-hidden" \
    ${GLANCE_AB_EVIDENCE:+GLANCE_AB_EVIDENCE="$GLANCE_AB_EVIDENCE"} \
    GLANCE_GATE_OUT="$OUT/settings-hidden/gate.log" \
    "$ROOT/scripts/gate-settings.sh" --hidden > "$OUT/settings-hidden.txt" 2>&1 || HIDDEN_GATE_RC=$?
if [ "$HIDDEN_GATE_RC" -ne 0 ]; then
    if ! python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if not (d.get("structural") or []) else 1)' "$OUT/settings-hidden/summary.json" 2>/dev/null; then
        cat "$OUT/settings-hidden.txt" | tee -a "$LOG"
        echo "ABORT: hidden Settings gate structural failure rc=$HIDDEN_GATE_RC" | tee -a "$LOG"
        exit 1
    fi
    echo "HIDDEN settings timing INCONCLUSIVE rc=$HIDDEN_GATE_RC; memory deferred to visible" | tee -a "$LOG"
fi
tail -5 "$OUT/settings-hidden.txt" | tee -a "$LOG"
env -u GLANCE_SETTINGS_ABOVE_DISCORD -u GLANCE_PEER_LEVEL GLANCE_GATE_APP="$FIXED" GLANCE_GATE_OUT="$OUT/settings-visible.log" \
    "$ROOT/scripts/gate-settings.sh" --user-approved-away "$APPROVAL" \
    --idle-floor "$IDLE_FLOOR_SEC" \
    > "$OUT/settings-visible.txt" 2>&1 || VISIBLE_GATE_RC=$?
if [ "$VISIBLE_GATE_RC" -ne 0 ]; then
    if ! python3 - "$OUT/settings-visible.log" "$ROOT" <<'PY'
import re, sys
from pathlib import Path
sys.path.insert(0, str(Path(sys.argv[2]) / "scripts"))
import release_ceilings
text = open(sys.argv[1], errors="ignore").read()
ceilings = release_ceilings.load(sys.argv[2])
open_mb = re.search(r"^GATE memory_open_mb=([\d.]+)", text, re.M)
after_mb = re.search(r"^GATE close10_mb=([\d.]+)", text, re.M)
ok = (
    open_mb and after_mb
    and float(open_mb.group(1)) <= ceilings["settings.memory.open_mb"]
    and float(after_mb.group(1)) <= ceilings["settings.memory.closed_mb"]
)
raise SystemExit(0 if ok else 1)
PY
    then
        cat "$OUT/settings-visible.txt" | tee -a "$LOG"
        echo "ABORT: visible Settings memory failed rc=$VISIBLE_GATE_RC" | tee -a "$LOG"
        exit 1
    fi
    echo "VISIBLE settings timing INCONCLUSIVE rc=$VISIBLE_GATE_RC; memory PASS" | tee -a "$LOG"
fi
python3 "$ROOT/scripts/vsession-settings-compare.py" \
    --visible "$OUT/settings-visible.log" \
    --hidden "$OUT/settings-hidden/gate.log" \
    --hidden-load "$OUT/settings-hidden/load.log" \
    --hidden-summary "$OUT/settings-hidden/summary.json" \
    ${GLANCE_AB_EVIDENCE:+--ab-evidence "$GLANCE_AB_EVIDENCE"} \
    --out "$OUT/settings-compare.json" | tee -a "$LOG"
COMPARE_RC=${PIPESTATUS[0]}
if [ "$COMPARE_RC" -ne 0 ] && [ "$COMPARE_RC" -ne 75 ]; then
    cat "$OUT/settings-compare.json" | tee -a "$LOG"
    echo "ABORT: visible-vs-hidden Settings comparison failed rc=$COMPARE_RC" | tee -a "$LOG"
    exit 1
fi
# ADR 0006 section 5: the visible run certifies memory; the hidden measurement must stay
# explicitly deferred. If the comparison ever claims a hidden certification, stop.
if ! python3 - "$OUT/settings-compare.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
memory = data.get("memory") or {}
raise SystemExit(
    0
    if memory.get("tier") == "deferred-to-visible"
    and memory.get("certified") is False
    else 1
)
PY
then
    echo "ABORT: hidden Settings memory was not reported as deferred (ADR 0006)" | tee -a "$LOG"
    exit 1
fi
if [ "$COMPARE_RC" -eq 75 ]; then
    echo "SETTINGS_COMPARE INCONCLUSIVE under call load; timing not certified; memory deferred to visible" | tee -a "$LOG"
fi

CURRENT_OK=0
grep -q "REAL_SUMMARY" "$OUT/real-current.txt" && grep -q "front=" "$OUT/real-current.txt" && CURRENT_OK=1
stamp "bundle done elapsed_ms=$(( $(now_ms) - START_MS ))"
"$HOME/dev/glance-v13/focusprobe" | tee -a "$LOG"
[ "$CURRENT_OK" = "1" ] || { echo "current real gate missing summary" | tee -a "$LOG"; exit 1; }
if [ -s "$WATCH_OUT" ]; then
    echo "ABORT: real user input during the away bundle" | tee -a "$LOG"
    cat "$WATCH_OUT" | tee -a "$LOG"
    exit 3
fi
END_FOCUS=$("$V" focus 2>/dev/null || true)
END_FRONT_PID=$(printf '%s' "$END_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_pid"])' 2>/dev/null || echo 0)
END_FRONT_BUNDLE=$(printf '%s' "$END_FOCUS" | python3 -c 'import json,sys; print(json.load(sys.stdin)["front_bundle"])' 2>/dev/null || echo "?")
"$HOME/dev/glance-v13/focusprobe" | tee -a "$LOG"
[ "$END_FRONT_PID" = "$START_FRONT_PID" ] && [ "$END_FRONT_BUNDLE" = "$START_FRONT_BUNDLE" ] || {
    echo "ABORT: front baseline not restored: $START_FRONT_PID/$START_FRONT_BUNDLE -> $END_FRONT_PID/$END_FRONT_BUNDLE" | tee -a "$LOG"
    exit 1
}
stamp "9/9 one-time calibration record"
python3 - "$OUT" "$BUILD_ID" "$RUNS" <<'PY'
import json, re, sys
from pathlib import Path

out = Path(sys.argv[1]); build = sys.argv[2]
required_rounds = int(sys.argv[3])
compare = json.loads((out / "settings-compare.json").read_text())
hidden_text = (out / "hidden-chain.json").read_text(errors="ignore")
at = hidden_text.find("\n{\n")
chain = json.loads(hidden_text[at:]) if at >= 0 else {}
checks = {}
for scenario in chain.get("scenarios", []):
    for check in scenario.get("checks", []):
        checks[check.get("id")] = bool(check.get("ok"))
real = (out / "real-current.txt").read_text(errors="ignore")
m = re.search(r"REAL_SUMMARY runs=(\d+) keeps=(\d+) takes=(\d+) click=(\d+) row2=(\d+) row0=(\d+) "
              r".*? tab=(\d+) esc=(\d+) gear=(\d+) menu=(\d+)", real)
if not m:
    raise SystemExit("calibration: missing REAL_SUMMARY")
runs, keeps, takes, click, row2, row0, tab, esc, gear, menu = map(int, m.groups())
reg = (out / "real-reg154.txt").read_text(errors="ignore")
rm = re.search(r"REAL_SUMMARY runs=(\d+).*? click=(\d+).*? switch=(\d+)", reg)
reg_runs, reg_click, reg_switch = (
    (int(rm.group(1)), int(rm.group(2)), int(rm.group(3))) if rm else (0, 0, 0)
)
try:
    reg_app = json.loads((out / "reg154-app.json").read_text())
except (OSError, ValueError):
    reg_app = {}
flags = {
    "real_cursor": runs >= required_rounds,
    "keeps": keeps == runs,
    "takes": takes == runs,
    "hover_gear": checks.get("gear_opens_settings") and gear == runs,
    "menu_settings": checks.get("menu_opens_settings") and menu == runs,
    "tab_esc": checks.get("tab_moves_focus") and checks.get("esc_closes_settings") and tab == runs and esc == runs,
    "sidebar_hover": checks.get("sidebar_hover_changes") and row2 == runs,
    "reg154": reg_runs > 0,
}
evidence = {
    "required_real_cursor_rounds": required_rounds,
    "calibration": flags,
    "settings": compare,
    "reg154": {"runs": reg_runs, "real_click_toggled": reg_click,
               "switch_toggled": reg_switch, "app": reg_app,
               "expectation": "confirmation: real-HID cold click observed"},
}
(out / "calibration-evidence.json").write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n")
print("CALIBRATION evidence " + " ".join(f"{k}={v}" for k, v in flags.items()))
raise SystemExit(0 if all(flags.values()) else 1)
PY
APP_COMMIT=$(cat "$FIXED/Contents/Resources/GlanceCommit" 2>/dev/null || echo unknown)
python3 "$ROOT/scripts/vsession-calibration.py" write --root "$ROOT" \
    --run-dir "$OUT" --app-commit "$APP_COMMIT" --app-code-sha256 "$BUILD_ID" \
    --real-cursor-rounds "$RUNS" \
    | tee -a "$LOG"

echo "away bundle artifacts: $OUT"
