#!/bin/sh
# The Stage Host's Settings timing verdict (away.settings.ab, ADR 0014): build the baseline arm
# from GLANCE_GATE_AB_BASE_REF (default origin/main, the last certified release line) and run the
# paired A/B against the candidate app the away run measured.
#
#   scripts/gate-ab-stage.sh CANDIDATE_APP --out OUT_DIR
#
# Exit codes are gate-ab.sh's; 65 also when the baseline cannot be built or predates the A/B
# harness (a baseline older than ADR 0014 cannot measure itself the same way).
set -u
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
CANDIDATE=${1:?usage: gate-ab-stage.sh CANDIDATE_APP --out OUT_DIR}
[ "${2:-}" = "--out" ] && [ -n "${3:-}" ] || { echo "usage: gate-ab-stage.sh CANDIDATE_APP --out OUT_DIR" >&2; exit 2; }
OUT=$3
REF=${GLANCE_GATE_AB_BASE_REF:-origin/main}
mkdir -p "$OUT"
echo "baseline ref: $REF"
built=$("$ROOT/scripts/gate-ab-build.sh" "$REF" baseline) || {
    echo "the baseline at $REF could not be built" >&2
    exit 65
}
echo "$built" | tee "$OUT/baseline.txt"
BASELINE=$(echo "$built" | sed -n 's/^app=//p')
exec "$ROOT/scripts/gate-ab.sh" --baseline "$BASELINE" --candidate "$CANDIDATE" --out "$OUT" \
    --pairs "${GLANCE_GATE_AB_PAIRS:-24}" --max-pairs "${GLANCE_GATE_AB_MAX_PAIRS:-60}"
