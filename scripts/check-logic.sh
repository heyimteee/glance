#!/usr/bin/env bash
# The logic verdict: format check, core tests and the pure notch scenarios, timed.
#
# This is the local counterpart of the Linux `rust` job in `.github/workflows/ci.yml`. It names
# the test targets explicitly, so a live or windowed suite can never be selected: `notch_e2e`
# runs on `CoreNotchDriver` against `FakePlatform`, with no app, window or real input. The driver
# switch is set to `core` because a parent shell can export `GLANCE_E2E_DRIVER=live` from an app
# run, and the notch suite would then drive the real binary even on macOS.
#
# Every command's output is printed, so a failing test is named by cargo itself: test output
# streams and a format diff is printed whole after the overlap. One `LOGIC VERDICT` line with the
# elapsed time closes the run. The first failure in logic order stops the notch suite, and its
# status becomes this script's status.
#
# Usage: scripts/check-logic.sh [--root DIR]
set -uo pipefail

ROOT=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --root)
            [ "$#" -ge 2 ] || { echo "check-logic: --root needs a directory" >&2; exit 2; }
            ROOT=$2
            shift 2
            ;;
        --help|-h)
            sed -n '2,/^set -uo/p' "${BASH_SOURCE[0]}" | sed '$d'
            exit 0
            ;;
        *)
            echo "check-logic: unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

ROOT="${ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
if [ ! -d "${ROOT}" ]; then
    echo "check-logic: not a directory: ${ROOT}" >&2
    exit 2
fi
ROOT="$(cd "${ROOT}" && pwd)"
cd "${ROOT}"

# The logic verdict is pure by definition. Keep the real app out of it even when the caller's
# environment says otherwise.
export GLANCE_E2E_DRIVER=core

now_ms() {
    python3 -c 'import time; print(int(time.time() * 1000))'
}

start_ms="$(now_ms)"
FAILED_STEP=""
fmt_log="$(mktemp "${TMPDIR:-/tmp}/glance-logic.XXXXXX")"
trap 'rm -f "${fmt_log}"' EXIT

run_step() {
    local label=$1
    shift
    printf '==> %s\n' "${label}"
    "$@"
    local rc=$?
    if [ "${rc}" -ne 0 ]; then
        FAILED_STEP="${label}"
    fi
    return "${rc}"
}

# The format check needs no build and overlaps the core test build; it would otherwise add more
# than a second to every verdict. Its output is kept until the core step finishes so a diff is
# printed whole instead of interleaved with compiler output.
printf '==> %s\n' "cargo fmt --all --check"
cargo fmt --all --check >"${fmt_log}" 2>&1 &
fmt_pid=$!

run_step "cargo test -p glance-core --locked" cargo test -p glance-core --locked
core_status=$?

if wait "${fmt_pid}"; then
    fmt_status=0
else
    fmt_status=$?
fi
if [ -s "${fmt_log}" ]; then
    printf '%s\n' "--- cargo fmt --all --check output ---"
    cat "${fmt_log}"
fi

if [ "${fmt_status}" -ne 0 ]; then
    status=${fmt_status}
    FAILED_STEP="cargo fmt --all --check"
elif [ "${core_status}" -ne 0 ]; then
    status=${core_status}
    FAILED_STEP="cargo test -p glance-core --locked"
else
    run_step "cargo test -p glance-e2e --test notch_e2e --locked" \
        cargo test -p glance-e2e --test notch_e2e --locked
    status=$?
fi

end_ms="$(now_ms)"
elapsed="$(python3 -c "print(f'{(${end_ms} - ${start_ms}) / 1000:.1f}')")"

if [ "${status}" -eq 0 ]; then
    printf 'LOGIC VERDICT: PASS in %ss\n' "${elapsed}"
else
    printf 'LOGIC VERDICT: FAIL in %ss (%s)\n' "${elapsed}" "${FAILED_STEP}" >&2
fi
exit "${status}"
