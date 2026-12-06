#!/usr/bin/env bash
# Regression-ledger coverage check (#v1.3.3).
#
# Fails when any `docs/regressions.md` entry has no tagged test/guard outside the docs, when a
# cited test file/function is missing, or when a source marker has no ledger row. The heavy
# lifting is `crates/glance-core/tests/regression_guards.rs`; this wrapper is what CI and the
# release gate call.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

if [[ "${1:-}" == "--list" ]]; then
    awk -F'|' '/^## Retired entries/{exit} /^\| REG-/{gsub(/^ +| +$/, "", $2); print $2}' docs/regressions.md
    exit 0
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
cargo test -p glance-core --test regression_guards -- --test-threads=1
