#!/usr/bin/env bash
# Fixture checks for scripts/check-logic.sh.
#
# The command is tested at its only interface: the shell command line. A fake `cargo` records the
# exact invocations and can fail one step, so these tests observe what the command runs, what it
# prints, and its exit status without compiling anything. The notch suite's driver switch is
# asserted from the child environment: a parent `GLANCE_E2E_DRIVER=live` must not reach cargo.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK="${HERE}/../check-logic.sh"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/glance-logic-test.XXXXXX")"
trap 'rm -rf "${WORK}"' EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

pass() {
    printf 'ok - %s\n' "$*"
}

# One fake cargo for every scenario. `GLANCE_FAKE_LOG` receives one line per call; the three
# failure switches inject a step failure (and a test name the command must leave visible).
mkdir -p "${WORK}/bin"
CALL_LOG="${WORK}/calls.log"
cat >"${WORK}/bin/cargo" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"${GLANCE_FAKE_LOG}"
case "$*" in
    "fmt --all --check")
        if [ "${GLANCE_FAKE_FMT_RC:-0}" -ne 0 ]; then
            printf 'Diff in crates/glance-core/src/machine.rs at line 1:\n-fn broken() {}\n+fn fixed() {}\n'
            exit "${GLANCE_FAKE_FMT_RC}"
        fi
        ;;
    "test -p glance-core --locked")
        if [ "${GLANCE_FAKE_CORE_RC:-0}" -ne 0 ]; then
            printf 'failures:\n    deliberate_core_failure\n'
            exit "${GLANCE_FAKE_CORE_RC}"
        fi
        ;;
    "test -p glance-e2e --test notch_e2e --locked")
        printf 'notch driver: GLANCE_E2E_DRIVER=%s\n' "${GLANCE_E2E_DRIVER-<unset>}" >>"${GLANCE_FAKE_LOG}"
        if [ "${GLANCE_FAKE_NOTCH_RC:-0}" -ne 0 ]; then
            printf 'failures:\n    deliberate_notch_failure\n'
            exit "${GLANCE_FAKE_NOTCH_RC}"
        fi
        ;;
    *)
        printf 'fake cargo: unexpected invocation: %s\n' "$*" >&2
        exit 99
        ;;
esac
SH
chmod +x "${WORK}/bin/cargo"

run_command() {
    local out
    : >"${CALL_LOG}"
    if out=$(PATH="${WORK}/bin:${PATH}" \
        GLANCE_FAKE_LOG="${CALL_LOG}" \
        GLANCE_E2E_DRIVER=live \
        bash "${CHECK}" --root "${WORK}" 2>&1); then
        rc=0
    else
        rc=$?
    fi
    printf '%s' "${out}"
    return "${rc}"
}

# Scenario switches are read from the environment of this test; every scenario starts clean.
export GLANCE_FAKE_FMT_RC=0 GLANCE_FAKE_CORE_RC=0 GLANCE_FAKE_NOTCH_RC=0

verdict_lines() {
    printf '%s\n' "$1" | grep -c '^LOGIC VERDICT:'
}

expect_verdict() {
    local out=$1 pattern=$2 name=$3
    [ "$(verdict_lines "${out}")" -eq 1 ] \
        || fail "${name}: expected exactly one verdict line; got:\n${out}"
    printf '%s\n' "${out}" | grep -Eq -- "${pattern}" \
        || fail "${name}: expected /${pattern}/ in the verdict; got:\n${out}"
}

# 1. Green: all three commands, one timed PASS, and the live switch is cleared. The format
# check runs beside the core tests, so the invocation order is not asserted; each must run once.
if ! out=$(run_command); then
    printf '%s\n' "${out}" >&2
    fail "green: expected the command to pass"
fi
calls="$(cat "${CALL_LOG}")"
for expected in \
    "fmt --all --check" \
    "test -p glance-core --locked" \
    "test -p glance-e2e --test notch_e2e --locked" \
    "notch driver: GLANCE_E2E_DRIVER=core"; do
    printf '%s\n' "${calls}" | grep -Fxq -- "${expected}" \
        || fail "green: missing invocation '${expected}'; got:\n${calls}"
done
[ "$(printf '%s\n' "${calls}" | wc -l)" -eq 4 ] \
    || fail "green: unexpected extra invocations:\n${calls}"
expect_verdict "${out}" '^LOGIC VERDICT: PASS in [0-9]+\.[0-9]s$' "green"
pass "green run: fmt, core, notch; one timed PASS; live switch cleared"

# 2. Formatting fails: the verdict names fmt, the diff stays visible, the core tests still run
# (the check overlaps the build) and the notch suite is skipped after the first failure.
export GLANCE_FAKE_FMT_RC=1
if out=$(run_command); then
    fail "fmt: expected a non-zero exit"
fi
printf '%s\n' "${out}" | grep -Fq 'Diff in crates/glance-core/src/machine.rs' \
    || fail "fmt: the failing diff was hidden:\n${out}"
expect_verdict "${out}" '^LOGIC VERDICT: FAIL in [0-9]+\.[0-9]s \(cargo fmt --all --check\)$' "fmt"
[ "$(wc -l <"${CALL_LOG}")" -eq 2 ] \
    || fail "fmt: expected fmt and core, then a stop:\n$(cat "${CALL_LOG}")"
grep -Fq 'test -p glance-core --locked' "${CALL_LOG}" \
    || fail "fmt: the overlapping core run did not happen:\n$(cat "${CALL_LOG}")"
pass "fmt failure: names fmt, keeps the diff, stops before the notch suite"
export GLANCE_FAKE_FMT_RC=0

# 2b. Both failures: the verdict names the first step in logic order (format), not the last one.
export GLANCE_FAKE_FMT_RC=1 GLANCE_FAKE_CORE_RC=1
if out=$(run_command); then
    fail "both: expected a non-zero exit"
fi
expect_verdict "${out}" '^LOGIC VERDICT: FAIL in [0-9]+\.[0-9]s \(cargo fmt --all --check\)$' "both"
pass "both failures: the verdict names the format check first"
export GLANCE_FAKE_FMT_RC=0 GLANCE_FAKE_CORE_RC=0

# 3. A core test fails: cargo output names it and the verdict names the step.
export GLANCE_FAKE_CORE_RC=1
if out=$(run_command); then
    fail "core: expected a non-zero exit"
fi
printf '%s\n' "${out}" | grep -Fq 'deliberate_core_failure' \
    || fail "core: the failing test name was hidden:\n${out}"
expect_verdict "${out}" '^LOGIC VERDICT: FAIL in [0-9]+\.[0-9]s \(cargo test -p glance-core --locked\)$' "core"
[ "$(wc -l <"${CALL_LOG}")" -eq 2 ] \
    || fail "core: the notch suite ran after the core failure:\n$(cat "${CALL_LOG}")"
pass "core failure: test name stays visible, notch suite not run"
export GLANCE_FAKE_CORE_RC=0

# 4. A notch scenario fails: same contract for the second test command.
export GLANCE_FAKE_NOTCH_RC=1
if out=$(run_command); then
    fail "notch: expected a non-zero exit"
fi
printf '%s\n' "${out}" | grep -Fq 'deliberate_notch_failure' \
    || fail "notch: the failing test name was hidden:\n${out}"
expect_verdict "${out}" '^LOGIC VERDICT: FAIL in [0-9]+\.[0-9]s \(cargo test -p glance-e2e --test notch_e2e --locked\)$' "notch"
pass "notch failure: test name stays visible, step named in the verdict"

printf 'check-logic fixture suite passed\n'
