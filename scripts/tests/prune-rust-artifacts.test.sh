#!/usr/bin/env bash
# Fixture checks for scripts/prune-rust-artifacts.sh.
#
# Every case runs with a temporary HOME, CARGO_HOME and RUSTUP_HOME plus a PATH shim for
# pgrep/lsof/rustup, so the real user directories are never inspected or touched.
#
# REG-192: see docs/regressions.md
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PRUNE="${HERE}/../prune-rust-artifacts.sh"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/glance-prune-test.XXXXXX")"
trap 'rm -rf "${WORK}"' EXIT

SHIM="${WORK}/bin"
mkdir -p "${SHIM}"
for tool in pgrep lsof; do
    cat >"${SHIM}/${tool}" <<'STUB'
#!/bin/sh
exit 1
STUB
    chmod +x "${SHIM}/${tool}"
done
cat >"${SHIM}/rustup" <<'STUB'
#!/bin/sh
exit 1
STUB
chmod +x "${SHIM}/rustup"

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

pass() {
    printf 'ok - %s\n' "$*"
}

# mkdir_old PATH: create a directory and give it a 40-day-old mtime (older than both the 7-day
# target age and the 30-day checkout age).
mkdir_old() {
    mkdir -p "$1"
    if ! touch -d '40 days ago' "$1" 2>/dev/null; then
        touch -t "$(date -v-40d +%Y%m%d%H%M)" "$1"
    fi
}

mkdir_recent() {
    mkdir -p "$1"
}

expect_dir() {
    [ -d "$1" ] || fail "expected directory to survive: $1"
}

expect_gone() {
    [ ! -e "$1" ] || fail "expected path to be removed: $1"
}

expect_match() {
    local out=$1 pattern=$2 what=$3
    printf '%s\n' "${out}" | grep -Eq -- "${pattern}" \
        || fail "${what}: expected /${pattern}/ in output; got:\n${out}"
}

expect_no_match() {
    local out=$1 pattern=$2 what=$3
    if printf '%s\n' "${out}" | grep -Eq -- "${pattern}"; then
        fail "${what}: did not expect /${pattern}/ in output; got:\n${out}"
    fi
}

run_prune() {
    local home=$1
    shift
    HOME="${home}" \
        CARGO_HOME="${home}/.cargo" \
        RUSTUP_HOME="${home}/.rustup" \
        PATH="${SHIM}:${PATH}" \
        bash "${PRUNE}" "$@"
}

# A fixture with the current Mac layout: the main checkout at ~/dev/glance, worktrees under
# ~/dev/glance-v13/<n>, shared targets at ~/dev/glance-target-*, and cargo git checkouts.
make_fixture() {
    local home=$1
    mkdir -p "${home}/dev/glance-v13/110/target/stale" \
        "${home}/dev/glance-v13/110/src" \
        "${home}/dev/glance-target-stale" \
        "${home}/dev/glance-target-v12-base/kept" \
        "${home}/dev/glance-target-v133-final3/kept" \
        "${home}/dev/glance-target-recent" \
        "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2" \
        "${home}/.cargo/git/checkouts/other-repo-0011223344556677"
    printf 'fn main() {}\n' >"${home}/dev/glance-v13/110/src/main.rs"
    mkdir_old "${home}/dev/glance-v13/110/target"
    mkdir_old "${home}/dev/glance-target-stale"
    mkdir_old "${home}/dev/glance-target-v12-base"
    mkdir_old "${home}/dev/glance-target-v133-final3"
    mkdir_recent "${home}/dev/glance-target-recent"
}

# Default roots, keep list and pinned Rune: dry-run reports the keep decisions, then --apply
# removes only the stale targets.
scenario_default_roots_and_pinned_rune() {
    local home="${WORK}/home-default"
    make_fixture "${home}"
    mkdir_old "${home}/dev/glance/target"
    cat >"${home}/dev/glance/Cargo.toml" <<'TOML'
[workspace]
members = []

[dependencies]
rune = { git = "https://github.com/heyimteee/rune", rev = "81a476506c1b367ae6b24a5d32f8b6a06e51971f" }
TOML
    mkdir_old "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"
    mkdir_old "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/deadbee"
    mkdir_recent "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/cafebab"
    mkdir_old "${home}/.cargo/git/checkouts/other-repo-0011223344556677/feedface"

    local dry
    dry=$(run_prune "${home}" --dry-run)

    expect_match "${dry}" "81a476506c1b" "dry-run reports the pinned Rune revision"
    expect_match "${dry}" "keep .*81a4765" "dry-run keeps the pinned Rune checkout"
    expect_match "${dry}" "keep .*glance-target-v12-base" "dry-run keeps glance-target-v12-base"
    expect_match "${dry}" "keep .*glance-target-v133-final3" "dry-run keeps glance-target-v133-final3"
    expect_match "${dry}" "recent .*glance-target-recent" "dry-run keeps a recent shared target"
    expect_match "${dry}" "stale .*glance-v13/110/target" "dry-run finds the stale worktree target"
    expect_match "${dry}" "stale .*glance/target" "dry-run finds the stale main-checkout target"
    expect_match "${dry}" "stale .*glance-target-stale" "dry-run finds the stale shared target"
    expect_match "${dry}" "stale .*deadbee" "dry-run finds the stale Rune checkout"
    expect_no_match "${dry}" "stale .*81a4765" "dry-run never marks the pinned Rune checkout stale"

    expect_dir "${home}/dev/glance-v13/110/target"
    expect_dir "${home}/dev/glance/target"
    expect_dir "${home}/dev/glance-target-stale"
    expect_dir "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"
    pass "default dry-run keeps the pinned/kept artifacts and reports the stale ones"

    run_prune "${home}" --apply >/dev/null

    expect_gone "${home}/dev/glance-v13/110/target"
    expect_gone "${home}/dev/glance/target"
    expect_gone "${home}/dev/glance-target-stale"
    expect_gone "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/deadbee"
    expect_gone "${home}/.cargo/git/checkouts/other-repo-0011223344556677/feedface"
    expect_dir "${home}/dev/glance-v13/110/src"
    [ -f "${home}/dev/glance-v13/110/src/main.rs" ] || fail "source file was removed"
    [ -f "${home}/dev/glance/Cargo.toml" ] || fail "Cargo.toml was removed"
    expect_dir "${home}/dev/glance-target-v12-base"
    expect_dir "${home}/dev/glance-target-v133-final3"
    expect_dir "${home}/dev/glance-target-recent"
    expect_dir "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"
    expect_dir "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/cafebab"
    pass "apply removes stale targets/checkouts and keeps the pinned/kept ones"
}

# The keep decision must come from the repo's Cargo.toml, not from a hard-coded hash.
scenario_rev_is_read_from_cargo_toml() {
    local home="${WORK}/home-read-rev"
    make_fixture "${home}"
    cat >"${home}/dev/glance-v13/110/Cargo.toml" <<'TOML'
[package]
name = "fixture"

[dependencies]
rune = { git = "https://github.com/heyimteee/rune", rev = "cafebabe1234567890abcdef1234567890abcdef" }
TOML
    mkdir_old "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/cafebab"
    mkdir_old "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"

    run_prune "${home}" --apply >/dev/null

    expect_dir "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/cafebab"
    expect_gone "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"
    pass "worktree Cargo.toml decides which checkout is current"
}

# If a Rune checkout exists but no rev can be read, --apply must refuse rather than guess.
scenario_unknown_rev_refuses_apply() {
    local home="${WORK}/home-unknown-rev"
    make_fixture "${home}"
    mkdir_old "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"

    local out rc
    set +e
    out=$(run_prune "${home}" --apply 2>&1)
    rc=$?
    set -e
    [ "${rc}" -eq 2 ] || fail "unknown rev: expected exit 2, got ${rc}; output:\n${out}"
    expect_match "${out}" "[Rr]efus" "unknown rev: explains the refusal"
    expect_dir "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"
    pass "apply refuses without a readable pinned Rune revision"
}

# The release gate invokes the script with an explicit --root and both final-cache keeps.
# That invocation must remove the gate checkout's stale target while keeping the pinned Rune
# checkout and the shared final targets.
scenario_gate_invocation_with_root_override() {
    local home="${WORK}/home-gate"
    local repo="${home}/dev/glance-v13/110"
    make_fixture "${home}"
    mkdir_old "${repo}/target"
    mkdir_old "${home}/dev/glance-v13/other/target"
    cat >"${repo}/Cargo.toml" <<'TOML'
[package]
name = "fixture"

[dependencies]
rune = { git = "https://github.com/heyimteee/rune", rev = "81a476506c1b367ae6b24a5d32f8b6a06e51971f" }
TOML
    mkdir_old "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"

    run_prune "${home}" --apply --age-days 7 --root "${repo}" \
        --keep glance-target-v12-base --keep glance-target-v133-final3 >/dev/null

    expect_gone "${repo}/target"
    expect_dir "${home}/dev/glance-v13/other/target"
    expect_dir "${home}/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765"
    expect_dir "${home}/dev/glance-target-v12-base"
    expect_dir "${home}/dev/glance-target-v133-final3"
    pass "gate-style --root run keeps the pinned Rune checkout and final caches"
}

scenario_default_roots_and_pinned_rune
scenario_rev_is_read_from_cargo_toml
scenario_unknown_rev_refuses_apply
scenario_gate_invocation_with_root_override
echo "prune-rust-artifacts: all checks passed"
