#!/usr/bin/env bash
# Fixture checks for scripts/check-docs.sh.
#
# Each scenario builds a tiny repository under a temporary directory. The green fixture has one
# source per fact; every other scenario mutates one copy and expects the docs check to name the
# broken fact. docs/audit is included in every fixture with forbidden content to prove that the
# frozen evidence is exempt.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK="${HERE}/../check-docs.sh"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/glance-docs-test.XXXXXX")"
trap 'rm -rf "${WORK}"' EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

pass() {
    printf 'ok - %s\n' "$*"
}

run_check() {
    local root=$1 out rc
    shift
    if out=$(bash "${CHECK}" --root "${root}" "$@" 2>&1); then
        rc=0
    else
        rc=$?
    fi
    printf '%s' "${out}"
    return "${rc}"
}

expect_ok() {
    local root=$1 name=$2 out
    if ! out=$(run_check "${root}"); then
        printf '%s\n' "${out}" >&2
        fail "${name}: expected the docs check to pass"
    fi
    pass "${name}"
}

expect_red() {
    local root=$1 name=$2 pattern=$3 out rc
    set +e
    out=$(run_check "${root}")
    rc=$?
    set -e
    [ "${rc}" -ne 0 ] || fail "${name}: expected the docs check to fail"
    printf '%s\n' "${out}" | grep -Eq -- "${pattern}" \
        || fail "${name}: expected /${pattern}/ in output; got:\n${out}"
    pass "${name}"
}

fresh() {
    local dest=$1
    cp -R "${GREEN}" "${dest}"
}

make_green() {
    local root=$1
    mkdir -p "${root}/crates/glance-core/src" \
        "${root}/crates/glance-e2e/src" \
        "${root}/crates/glance-e2e/tests" \
        "${root}/docs/adr" \
        "${root}/docs/agents" \
        "${root}/docs/audit/2026-12" \
        "${root}/docs/history"

    cat >"${root}/Cargo.toml" <<'TOML'
[workspace]
members = [
    "crates/glance-core",
    "crates/glance-e2e",
]

[workspace.dependencies]
rune = { git = "https://github.com/heyimteee/rune", rev = "81a476506c1b367ae6b24a5d32f8b6a06e51971f", default-features = false }

[profile.release]
opt-level = 3
panic = "unwind"
TOML

    cat >"${root}/release.toml" <<'TOML'
schema = 1

[settings.memory]
open_mb = 33.0
open_floor_mb = 28.0
closed_mb = 29.4
closed_floor_mb = 24.4
graphics_mb = 0.0

[settings.latency]
first_switch_ms = 17
first_switch_drops = 1
preview_ms = 28
preview_drops = 3

[notch.memory]
deep_dormant_mb = 23.0
deep_dormant_floor_mb = 18.0
warm_dormant_mb = 27.0
warm_dormant_floor_mb = 22.0
compact_mb = 35.0
compact_floor_mb = 30.0
expanded_mb = 51.0
expanded_floor_mb = 46.0
TOML

    cat >"${root}/README.md" <<'MD'
# Glance

Glance is a two-crate Rust workspace. See [architecture](docs/architecture.md) and
[Rune](https://github.com/heyimteee/rune).

The release profile uses `panic = "unwind"` so AppKit guards stay active.
The 33 MB Settings ceiling is approved in [ADR 0006](docs/adr/0006-ceilings-policy.md).
MD

    cat >"${root}/CHANGELOG.md" <<'MD'
# Changelog

Historical release notes.
MD

    cat >"${root}/GLOSSARY.md" <<'MD'
# Glossary
MD

    cat >"${root}/docs/architecture.md" <<'MD'
# Architecture

| Crate | Responsibility |
|---|---|
| `glance-core` | domain |
| `glance-e2e` | parity |

Rune is pinned from https://github.com/heyimteee/rune at
`81a476506c1b367ae6b24a5d32f8b6a06e51971f`.

The release profile is `panic = "unwind"`.

Parity scenarios: **2** in `crates/glance-e2e/tests/notch_e2e.rs`.
MD

    cat >"${root}/docs/regressions.md" <<'MD'
# Ledger

Coverage is computed: run `scripts/check-docs.sh --ledger-summary`.

| ID | Bug | Root cause | Test(s) | Tier | Red proof |
|---|---|---|---|---|---|
| REG-001 | one | cause | test | headless | observed red [2026-12-06] (mutation) |
| REG-002 | two | cause | test | headless | unproven (added with fix; no failing run recorded) |
| REG-003 | three | cause | test | headless | unproven (policy decision) |
MD

    cat >"${root}/docs/adr/README.md" <<'MD'
# ADR index

| ADR | Title |
|---|---|
| [0001-test](0001-test.md) | Test decision |
| [0006-ceilings](0006-ceilings-policy.md) | Approved ceilings |
MD

    cat >"${root}/docs/adr/0001-test.md" <<'MD'
# ADR 0001 — Test decision

- Status: Accepted
- Date: 2026-12-06
MD

    cat >"${root}/docs/adr/0006-ceilings-policy.md" <<'MD'
# ADR 0006 — Approved ceilings

- Status: Accepted
- Date: 2026-12-06

## Decision

4. **The approved values are**:
   - Settings memory: **28-33 MB open / 24.4-29.4 MB closed / 0 MB graphics**.
   - Settings media first switch: **≤ 17 ms and ≤ 1 dropped frame**.
   - Settings Preview: **≤ 28 ms and ≤ 3 dropped frames**.
   - Notch memory: **Deep Dormant 18-23 MB / Warm Dormant 22-27 MB / Compact Pill 30-35 MB /
     Expanded Notch 46-51 MB**.
MD

    cat >"${root}/docs/agents/domain.md" <<'MD'
# Domain docs

Read GLOSSARY.md and docs/adr/.
MD

    cat >"${root}/docs/ci.md" <<'MD'
# CI

Runs `scripts/check-docs.sh`.
MD

    cat >"${root}/docs/history/v1-plan.md" <<'MD'
# Frozen v1 plan (historical)

Historical text may name the old `anomalyco/rune` source. This is kept as history.
MD

    cat >"${root}/crates/glance-e2e/README.md" <<'MD'
# glance-e2e

- `tests/notch_e2e.rs` — the parity suite (2 scenarios: lifecycle, media).
MD

    cat >"${root}/crates/glance-e2e/tests/notch_e2e.rs" <<'RS'
#[test]
fn one() {}

#[test]
fn two() {}
RS

    cat >"${root}/docs/audit/2026-12/bad.md" <<'MD'
# Frozen audit evidence

<<GATE NUMBERS>> https://github.com/anomalyco/rune `panic = "abort"`
/home/tristan/dev/glance [missing](./not-there.md)
MD
}

GREEN="${WORK}/green"
make_green "${GREEN}"

# The green fixture must pass every rule, including the audit exemption.
expect_ok "${GREEN}" "green fixture passes"

# The ledger counts are computed on demand, never stored in the ledger.
summary="$(run_check "${GREEN}" --ledger-summary)" \
    || fail "ledger summary: expected the summary command to pass"
[ "${summary}" = "regression ledger: 1 observed red, 2 unproven, 3 total" ] \
    || fail "ledger summary: unexpected output '${summary}'"
pass "--ledger-summary prints observed, unproven and total counts"

# Only an 'observed red' cell counts as verified: an 'unproven' row does not.
case_root="${WORK}/ledger-summary-observed"
fresh "${case_root}"
sed -i.bak 's/| unproven (added with fix; no failing run recorded) |/| observed red [2026-12-06] (mutation) |/' \
    "${case_root}/docs/regressions.md"
rm -f "${case_root}/docs/regressions.md.bak"
summary="$(run_check "${case_root}" --ledger-summary)" \
    || fail "ledger summary observed: expected the summary command to pass"
[ "${summary}" = "regression ledger: 2 observed red, 1 unproven, 3 total" ] \
    || fail "ledger summary observed: unexpected output '${summary}'"
pass "ledger summary counts only observed-red rows"

# A legacy 'yes' cell is not red evidence under the current schema.
case_root="${WORK}/ledger-summary-legacy"
fresh "${case_root}"
printf '\n| REG-004 | four | cause | test | headless | yes (legacy) |\n' \
    >>"${case_root}/docs/regressions.md"
summary="$(run_check "${case_root}" --ledger-summary)" \
    || fail "ledger summary legacy: expected the summary command to pass"
[ "${summary}" = "regression ledger: 1 observed red, 2 unproven, 4 total" ] \
    || fail "ledger summary legacy: unexpected output '${summary}'"
pass "ledger summary ignores legacy yes cells"

# A template placeholder is never allowed outside the frozen audit.
case_root="${WORK}/placeholder"
fresh "${case_root}"
printf '\n<<GATE NUMBERS>>\n' >>"${case_root}/docs/architecture.md"
expect_red "${case_root}" "placeholder fails" "placeholder"

# The crate table is checked against Cargo.toml, not prose memory.
case_root="${WORK}/crate-table"
fresh "${case_root}"
sed -i.bak '/glance-e2e.*parity/d' "${case_root}/docs/architecture.md"
rm -f "${case_root}/docs/architecture.md.bak"
expect_red "${case_root}" "missing crate row fails" "crate"

# The README crate count is checked against Cargo.toml for every mention.
case_root="${WORK}/crate-count"
fresh "${case_root}"
printf '\nAn older note called this a four-crate workspace.\n' >>"${case_root}/README.md"
expect_red "${case_root}" "crate count mismatch fails" "crate count"

# The retired upstream URL is stale in current docs (history and audit may keep it).
case_root="${WORK}/rune-source"
fresh "${case_root}"
printf '\nOld: https://github.com/anomalyco/rune\n' >>"${case_root}/README.md"
expect_red "${case_root}" "stale Rune source fails" "anomalyco/rune"

# The panic strategy is checked against Cargo.toml and is banned as a prescription.
case_root="${WORK}/panic-abort"
fresh "${case_root}"
printf '\nUse `panic = "abort"` for size.\n' >>"${case_root}/docs/architecture.md"
expect_red "${case_root}" "panic abort fails" "panic"

# A current README Settings ceiling must match release.toml.
case_root="${WORK}/ceiling-readme"
fresh "${case_root}"
sed -i.bak 's/The 33 MB Settings ceiling/The 55 MB Settings ceiling/' \
    "${case_root}/README.md"
rm -f "${case_root}/README.md.bak"
expect_red "${case_root}" "README ceiling mismatch fails" "release.toml"

# A README that neither states nor links the ceiling source is not authoritative.
case_root="${WORK}/ceiling-readme-link"
fresh "${case_root}"
sed -i.bak '/33 MB Settings ceiling/d' "${case_root}/README.md"
rm -f "${case_root}/README.md.bak"
expect_red "${case_root}" "missing README ceiling link fails" "no link"

# ADR 0006's approved values must match release.toml.
case_root="${WORK}/ceiling-adr"
fresh "${case_root}"
sed -i.bak 's/Settings memory: \*\*28-33 MB open/Settings memory: **55-33 MB open/' \
    "${case_root}/docs/adr/0006-ceilings-policy.md"
rm -f "${case_root}/docs/adr/0006-ceilings-policy.md.bak"
expect_red "${case_root}" "ADR ceiling mismatch fails" "ADR 0006"

# The ledger must not store a hand-maintained coverage count.
case_root="${WORK}/ledger-count"
fresh "${case_root}"
printf '\n**Coverage:** 2 entries, 1 verified-red.\n' >>"${case_root}/docs/regressions.md"
expect_red "${case_root}" "hardcoded ledger count fails" "hardcoded ledger count"

# The current parity scenario count is computed from notch_e2e.rs.
case_root="${WORK}/scenario-count"
fresh "${case_root}"
sed -i.bak 's/Parity scenarios: \*\*2\*\*/Parity scenarios: **3**/' \
    "${case_root}/docs/architecture.md"
rm -f "${case_root}/docs/architecture.md.bak"
expect_red "${case_root}" "scenario count mismatch fails" "scenario"

# Every ADR has an index row and every index row has a file.
case_root="${WORK}/adr-index"
fresh "${case_root}"
cat >"${case_root}/docs/adr/0002-unindexed.md" <<'MD'
# ADR 0002 — Unindexed

- Status: Accepted
MD
expect_red "${case_root}" "unindexed ADR fails" "ADR"

# Relative links in current docs must resolve.
case_root="${WORK}/dead-link"
fresh "${case_root}"
printf '\nSee [missing](./missing.md).\n' >>"${case_root}/README.md"
expect_red "${case_root}" "dead relative link fails" "link"

# Current docs may not name the local workspace.
case_root="${WORK}/local-path"
fresh "${case_root}"
printf '\nBuild in `/home/tristan/dev/glance`.\n' >>"${case_root}/README.md"
expect_red "${case_root}" "local workspace path fails" "local"

# The #97 Settings contract is current, not the retired restore session.
case_root="${WORK}/settings-focus"
fresh "${case_root}"
printf '\nSettings yields and restores the previous app.\n' >>"${case_root}/README.md"
expect_red "${case_root}" "stale Settings focus text fails" "Settings focus"

echo "check-docs: all checks passed"
