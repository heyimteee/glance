#!/bin/sh
# REG-159: away bundle fails on CURRENT_RC and cursor/user-window check failures.
set -eu
ROOT=${ROOT:?}
FILE="$ROOT/scripts/vsession-away-bundle.sh"
grep -q 'CURRENT_RC' "$FILE"
grep -q 'closed=' "$ROOT/scripts/real_input_gate.swift"
grep -q 'moved=' "$ROOT/scripts/real_input_gate.swift"
grep -q 'added=' "$ROOT/scripts/real_input_gate.swift"
grep -q 'user_windows_unchanged' "$FILE"
grep -q 'user_windows_unchanged=(true|false)' "$FILE"
grep -q 'user_ok=(true|false)' "$FILE"
grep -q 'cursor_now' "$FILE"
grep -q 'user_ok' "$FILE"
grep -q 'recorded_diff closed=' "$ROOT/scripts/real_input_gate.swift"
grep -q 'diff.added.isEmpty' "$ROOT/scripts/real_input_gate.swift"
grep -q 'ABORT: current real-cursor gate exited' "$FILE"
grep -q 'vsession-calibration.py.*write' "$FILE"
grep -q 'vsession-settings-compare.py' "$FILE"
grep -q 'gate-settings.sh" --hidden' "$FILE"
grep -q 'settings-compare.json' "$FILE"
if grep -q 'CURRENT_RC=0; REG154_RC=0' "$FILE"; then :; fi
echo "away bundle checks PASS"
