#!/usr/bin/env bash
# REG-195: see docs/regressions.md
# The shell gate reads the same release.toml the product compiles in (ADR 0006).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "${HERE}/test_release_ceilings.py" "$@"
