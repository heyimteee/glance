#!/bin/bash
# One-command FINAL-2 calibration: serialized session, quiet >=180 s, abort/retry on input,
# Token-gated: --user-approved-away <token> is required by this calibration wrapper.
# record, final hidden gate. Usage: vsession-final-calibration.sh <approval-token>
set -u
TOKEN=${1:?token}
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
APP=${FINAL_DEV_APP:-"$HOME/dev/glance-v13/final2/dist/Glance.app"}
PROD=${FINAL_PROD_APP:-"$HOME/dev/glance-v13/final2/dist/GlanceProduction.app"}
OUT=${GLANCE_FINAL_OUT:-"${GLANCE_TMP_ROOT:-/tmp/opencode}/final-calibration-$(date +%Y%m%dT%H%M%S)"}
mkdir -p "$OUT"
"$ROOT/tools/vsession/dylib/build.sh" >/dev/null 2>&1 || { echo "dylib build failed" >&2; exit 1; }
"$ROOT/tools/vsession/ctl/build.sh" >/dev/null 2>&1 || { echo "ctl build failed" >&2; exit 1; }
"$ROOT/tools/vsession/scenario/build.sh" >/dev/null 2>&1 || { echo "scenario build failed" >&2; exit 1; }
"$ROOT/tools/vsession/user-input/build.sh" >/dev/null 2>&1 || { echo "user-input detector build failed" >&2; exit 1; }
cp "$ROOT/tools/vsession/dylib/build/vpointer.dylib" "$ROOT/tools/vsession/build/vpointer.dylib" 2>/dev/null || true
DETECT="$ROOT/tools/vsession/user-input/build/user-input-detect"
relaunch() { open /Applications/Glance.app >/dev/null 2>&1 || true; sleep 1; }
quit_user_glance() {
  local pid
  pid=$(pgrep -f '^/Applications/Glance.app/Contents/MacOS/Glance$' | head -1 || true)
  [ -n "$pid" ] || return 0
  ps -p "$pid" -o command= | grep -qx '/Applications/Glance.app/Contents/MacOS/Glance' || return 0
  echo "quit production Glance pid=$pid" >> "$OUT/progress.txt"
  osascript -e 'tell application id "com.heyimteee.glance" to quit' >/dev/null 2>&1 || true
  for _ in $(seq 1 30); do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
}
DEADLINE=$((SECONDS + 3600)); attempt=0
while [ "$SECONDS" -lt "$DEADLINE" ]; do
  attempt=$((attempt + 1))
  quit_user_glance
  if ! "$DETECT" --seconds 180; then
    relaunch
    echo "attempt $attempt: real input during the 180 s quiet window" >> "$OUT/progress.txt"
    sleep 5
    continue
  fi
  echo "attempt $attempt start $(date '+%H:%M:%S') quiet=180" >> "$OUT/progress.txt"
  VSESSION_FIXED="$APP" GLANCE_AWAY_ALLOW_PRODUCTION_GLANCE=1 GLANCE_WRAPPER_QUIET=1 \
    GLANCE_453E07B_APP="${GLANCE_453E07B_APP:-$HOME/dev/glance-v13/e2e-pre/dist/GlanceE2EPre.app}" \
    GLANCE_453E07B_BID="${GLANCE_453E07B_BID:-com.heyimteee.glance.dev.e2epre}" \
    GLANCE_453E07B_COMMIT="${GLANCE_453E07B_COMMIT:-453e07b}" \
    GLANCE_AWAY_RUNS=10 GLANCE_AWAY_REG154_RUNS=6 \
    nice -n 19 "$ROOT/scripts/vsession-away-bundle.sh" --user-approved-away "$TOKEN" \
      --idle-floor 180 > "$OUT/away-$attempt.log" 2>&1
  rc=$?
  relaunch
  echo "attempt $attempt rc=$rc end $(date '+%H:%M:%S')" >> "$OUT/progress.txt"
  if [ "$rc" -eq 0 ] && ls "$ROOT"/tools/vsession/calibration/*.json >/dev/null 2>&1; then break; fi
  [ "$rc" -eq 3 ] || [ "$rc" -eq 5 ] || [ "$rc" -eq 1 ] || break
  sleep 5
done
relaunch
# The release gate resolves these from GLANCE_CANARY_ROOT; name the same root here so the
# calibration run, the gate and the canary identity check all agree even when the parent shell
# has already overridden one path.
export GLANCE_CANARY_ROOT="${GLANCE_CANARY_ROOT:-$HOME/dev/glance-v13}"
export VSESSION_CANARY027="${VSESSION_CANARY027:-$GLANCE_CANARY_ROOT/canary027/dist/GlanceCanary027.app}"
export VSESSION_PRE076="${VSESSION_PRE076:-$GLANCE_CANARY_ROOT/e2e-pre076/dist/GlanceE2EPre076.app}"
export VSESSION_CANARY_ACT="${VSESSION_CANARY_ACT:-$GLANCE_CANARY_ROOT/t85-canary-activation/GlanceActivationCanary.app}"
GLANCE_APP_BIN="$APP/Contents/MacOS/Glance" GLANCE_PRODUCTION_APP="$PROD" \
  CARGO_TARGET_DIR="$HOME/dev/glance-v13/t84/target" \
  nice -n 19 "$ROOT/scripts/verify-release-gate.sh" --final --hidden > "$OUT/final.log" 2>&1
final_rc=$?
echo "FINAL_CALIBRATION attempts=$attempt final_rc=$final_rc out=$OUT" | tee -a "$OUT/progress.txt"
exit "$final_rc"
