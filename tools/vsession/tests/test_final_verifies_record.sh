#!/usr/bin/env bash
# REG-195: see docs/regressions.md
# Final verifies the bound record; it never re-runs the away tier (ADR 0006).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "${HERE}/test_final_verifies_record.py" "$@"
