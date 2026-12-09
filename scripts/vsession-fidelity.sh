#!/bin/sh
# Visible-reference fidelity guard (REG-156/REG-157).
#
# Reference: VISIBLE minimal-hook run (real window levels, real occlusion).
# Candidate: HIDDEN full-hook run (below-wallpaper levels + occlusion override).
# Compares decisions, Rune regions, geometry and timing (first frame, settle, region publish,
# present cadence, RSS). Requires HIDIdleTime > 600 s: the visible reference runs only in an
# away window, never while the user is present. Use scripts/vsession-hidden-consistency.sh
# for the hidden all-vs-minimal self-check.
set -eu
case " $* " in
    *" --hidden-only "*) ;;
    *" --user-approved-away "*) ;;
    *) echo "ABORT: visible/real runs require --user-approved-away <token>" >&2; exit 64 ;;
esac
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
exec python3 "$ROOT/scripts/vsession-fidelity.py" "$@"
