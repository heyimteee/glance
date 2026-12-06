#!/bin/sh
# The real Settings interaction matrix (09-F3): every deterministic off-screen scenario runs in
# its own process, and any failure fails this script. Called by the hidden release gate.
# Visible-tier scenarios (`pixels`, `sidebar-live`) move the window onto the display, so they are
# never part of this step; `stress` joins only when GLANCE_SETTINGS_STRESS_SECS is set.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
[ "$(uname -s)" = "Darwin" ] || {
    echo "error: scripts/settings-interaction-matrix.sh must run on macOS" >&2
    exit 1
}
cd "$ROOT"
exec cargo test -p glance-macos --test settings_interaction_live --locked --offline -- \
    --scenario all "$@"
