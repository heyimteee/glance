#!/usr/bin/env bash
# REG-T109-1: see docs/regressions.md
# Hidden memory is measured and deferred; only the visible tier certifies it (ADR 0006).
set -euo pipefail
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
python3 "${HERE}/test_memory_tier.py" "$@"
python3 "${HERE}/test_settings_compare.py" "$@"
python3 "${HERE}/test_memory_overhead.py" "$@"
