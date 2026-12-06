#!/bin/sh
# The real Settings interaction matrix (09-F3): every deterministic off-screen scenario runs in
# its own process, and any failure fails this script. Called by the hidden release gate.
# Visible-tier scenarios (`pixels`, `sidebar-live`) move the window onto the display, so they are
# never part of this step; `stress` joins only when GLANCE_SETTINGS_STRESS_SECS is set.
#
# The gate also requires the matrix's positive `SETTINGS_MATRIX_OK scenarios=N` token, so a
# future arm that silently prints OK without running a scenario fails instead of certifying.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
[ "$(uname -s)" = "Darwin" ] || {
    echo "error: scripts/settings-interaction-matrix.sh must run on macOS" >&2
    exit 1
}
cd "$ROOT"
LOG=$(mktemp "${TMPDIR:-/tmp}/glance-settings-matrix.XXXXXX")
trap 'rm -f "$LOG"' EXIT INT TERM
if ! cargo test -p glance-macos --test settings_interaction_live --locked --offline -- \
    --scenario all "$@" >"$LOG" 2>&1; then
    cat "$LOG"
    echo "settings matrix: FAIL" >&2
    exit 1
fi
cat "$LOG"
if ! grep -Eq 'SETTINGS_MATRIX_OK scenarios=[1-9][0-9]*' "$LOG"; then
    echo "settings matrix: FAIL (no scenario count; the run did not exercise the matrix)" >&2
    exit 1
fi
echo "settings matrix: PASS"
