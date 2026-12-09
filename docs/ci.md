# CI

`.github/workflows/ci.yml` is the gate for the crates that do not need macOS. Decision 3 in #88:
"Linux CI for the pure crates now; a Mac runner later."

## Triggers

- every push to `main`, `renewal/integration` and `gates/integration`;
- every pull request (any base branch);
- `workflow_dispatch` for a manual run.

A newer run on the same ref cancels the older one. The workflow has `contents: read` only.

## What runs

Two jobs on `ubuntu-latest`.

### `docs` — documentation contract

`scripts/check-docs.sh` is the check described in [ADR 0012](adr/0012-documentation-authority.md).
It verifies the facts that have a mechanical source:

- no template placeholders outside the frozen audit;
- the crate table and the README count against `Cargo.toml`;
- the Rune repository and revision against `Cargo.toml`;
- the release panic strategy against `Cargo.toml`, and no abort prescription;
- the approved ceilings in ADR 0006, and any current README Settings ceiling, against
  `release.toml`;
- that the regression ledger stores no hardcoded counts (`--ledger-summary` prints the observed,
  unproven and total counts);
- the parity scenario count against `crates/glance-e2e/tests/notch_e2e.rs`;
- the ADR index against the files;
- relative links and local workspace paths;
- the retired v1 plan and the #97 Settings focus contract.

The job first runs `scripts/tests/check-docs.test.sh`, which builds a green fixture and mutates it
once per rule to observe the check fail. The frozen `docs/audit` fixture carries forbidden text
and must still pass. The repository check then runs.

The ledger counts are computed, not stored: `scripts/check-docs.sh --ledger-summary` prints the
observed-red, unproven and total counts from the table. Only an `observed red` cell counts as
verified; `unproven` rows are reported, not hidden.

### `rust` — pure core and notch scenarios

The toolchain is pinned in `rust-toolchain.toml` (currently Rust
1.100.0 plus `clippy` and `rustfmt`; the workflow reads the channel from that file, so the pin has
one owner). Cargo's registry, git checkouts and `target/` are cached on `Cargo.lock` +
`rust-toolchain.toml`.

The workflow runs the same three verdict commands as `scripts/check-logic.sh`, plus clippy for
both crates:

```sh
cargo fmt --all --check
cargo clippy -p glance-core --all-targets --locked -- -D warnings
cargo clippy -p glance-e2e --all-targets --locked -- -D warnings
cargo test -p glance-core --locked
cargo test -p glance-e2e --test notch_e2e --locked
```

- `fmt` covers the whole workspace, including the macOS crates; formatting needs no compilation,
  so this is the one check that sees every crate.
- `clippy` treats warnings as errors for `glance-core` and `glance-e2e`, with all targets (library,
  unit tests, the integration test binaries). No lint is loosened for CI.
- `test -p glance-core` runs the library tests, the integration tests and the doc tests: the full
  `glance-core` suite, with 0 ignored.
- `test -p glance-e2e --test notch_e2e` runs the 45 whole-notch Scenarios on `CoreNotchDriver`
  over `FakePlatform` (45 tests, under 10 ms measured 2026-12-08). No app, window, screen or real
  input is involved. The target is named explicitly and `GLANCE_E2E_DRIVER` is pinned to `core`
  for the step, so no live or windowed suite can be selected by an inherited environment variable
  or by a future `--all-targets`.
- `--locked` fails the job when `Cargo.lock` is stale instead of silently re-resolving. A
  dependency change must commit the updated lock file.

On a warm local target dir the commands finish in a few seconds (the three-command logic verdict
measured 2.3 s with no edit on 2026-12-08); a cold Linux build of the pinned Rune crates is the
bulk of the CI time, which is what the cache is for.

### Logic verdict locally

`scripts/check-logic.sh` is the local counterpart of the `rust` job for a logic change. It runs
the three verdict commands (format, `glance-core`, `notch_e2e`) with the same flags, prints every
test name and diff to the terminal, and closes with one timed line:

```text
LOGIC VERDICT: PASS in 2.3s
```

The format check overlaps the core-test build; when either fails, the notch suite is not started.
The verdict line names the first failure in logic order and the command exits with that step's
status:

```text
LOGIC VERDICT: FAIL in 5.3s (cargo test -p glance-core --locked)
```

The script clears `GLANCE_E2E_DRIVER` to `core` for the same reason the CI step pins it: a parent
shell that exported `live` must not turn the logic verdict into a live app run.

`bash scripts/tests/check-logic.test.sh` replaces cargo with a fake that records the exact
invocations and can fail one step. It proves the contract without compiling: the three named
targets, one timed verdict, failing test names kept visible, the first failure in logic order and
the `core` driver switch. CI runs the fixture before the toolchain install.

The stress walk is not part of this command. `notch_stress` is `#[ignore]` and takes
`GLANCE_STRESS_SECS` as a whole number of seconds, so one seed already costs about 1.4 s and a
small fixed set of three costs about 3.4 s. A code edit already takes 6.8 to 7.0 s on the Linux
host measured 2026-12-08, so the stress walk would push a logic change past 10 s. It remains the
explicit soak documented in `crates/glance-e2e/README.md`.

## Randomised state-machine walks

Three core tests mutate a `NotchSession` with a deterministic pseudo-random event stream and
assert invariants after every step:

| Test file | Test | Steps |
|---|---|---:|
| `crates/glance-core/tests/notch_machine.rs` | `exhaustive_event_walk_...` | 2,000 |
| `crates/glance-core/tests/battery_bridge.rs` | `randomized_battery_and_notch_walk_...` | 1,500 |
| `crates/glance-core/tests/multimonitor_fullscreen_bridge.rs` | `randomized_multimonitor_and_fullscreen_walk_...` | 400 |

Each walk is a function of a `u64` seed and draws the same sequence on every run. CI runs every
walk over the seed it was written with plus the fixed set `CI_WALK_SEEDS` in
`crates/glance-core/tests/common/mod.rs` (five extra seeds, so six runs per walk). A failing walk
names the seed in the panic.

`GLANCE_WALK_SEEDS` replaces the set for a local sweep, decimal or `0x` hex, comma or space
separated:

```sh
GLANCE_WALK_SEEDS=0x5EED_CAFE_1234_ABCD cargo test -p glance-core --test notch_machine
GLANCE_WALK_SEEDS=$(seq 1 500 | paste -sd,) \
  cargo test -p glance-core --test notch_machine --test battery_bridge \
    --test multimonitor_fullscreen_bridge
```

The 500-seed sweep above was run once on 2026-12-06: green, about seven seconds. It found one
harness flaw (the walk injected a "fired" timer carrying the live attempt while the fake platform
still held it, a state no real platform can produce); the walks now build stale attempts through
`common::stale_timer_event`, and seed `0xf` is kept in the fixed set as a guard for that rule.

## Coverage

Covered on Linux by this workflow:

| Crate | Covered | Notes |
|---|---|---|
| `glance-core` | yes | fmt, clippy (all targets) and the full test suite |
| `glance-e2e` | yes | fmt, clippy (all targets) and the 45 pure notch Scenarios (`notch_e2e`) |
| formatting of every crate | yes | `cargo fmt --all --check` |

Not covered, and why:

| Crate / tier | Why not |
|---|---|
| `glance-macos` | AppKit, IOKit and EventKit through objc2; the crate does not compile on Linux |
| `glance-ui` | needs Rune's macOS renderer and, on Linux, the temporary Rune `sctk-adwaita` patch that must not be committed (workspace notes) |
| `glance-app` | depends on `glance-macos` and `glance-ui`; macOS entrypoint, harness and gate live here |
| `glance-e2e` live targets | `live_window`, `notch_mouse_events` and `hour_media_live` are whole-file `#![cfg(target_os = "macos")]` live-app suites; `notch_stress` is `#[ignore]` and takes whole seconds, so it stays a deliberate soak. CI names only `--test notch_e2e` |
| live / hidden / visible tiers, release gate, memory ceilings, captures | need the Mac, real windows, real input or the app bundle; the release gate still runs there |
| clippy and tests of the macOS crates | run on the Mac (brief gates: `cargo clippy --workspace --all-targets`, `cargo test`) |

So a green run proves: the pure core and the pure notch scenarios are formatted, lint-clean and
pass their full suites (including the six-seed core walks) on Linux. It says nothing about the
macOS crates, the live notch driver or the release gate; those remain manual until the Mac runner
exists.

## Dependencies and authentication

`glance` is private, so `actions/checkout` authenticates with the workflow's `GITHUB_TOKEN`
(`contents: read`); no extra secret.

The pinned git dependencies (`rune`, `rune-core`, `rune-motion`, `procwatch` and the three
`[patch.crates-io]` entries, all rev `2316443…`) come from **`heyimteee/rune`, which is public**
(`gh repo view heyimteee/rune --json visibility` → `PUBLIC`, checked 2026-12-06). Cargo fetches it
anonymously over HTTPS, so **no secret is required today**.

If `heyimteee/rune` ever becomes private, add a fine-grained, read-only personal access token
scoped to that repository as the repository secret `RUNE_READ_TOKEN`, and rewire cargo to the git
CLI after the checkout step:

```yaml
      - name: Authenticate the pinned Rune checkout
        env:
          CARGO_NET_GIT_FETCH_WITH_CLI: "true"
          RUNE_READ_TOKEN: ${{ secrets.RUNE_READ_TOKEN }}
        run: >-
          git config --global
          url."https://x-access-token:${RUNE_READ_TOKEN}@github.com/".insteadOf
          "https://github.com/"
```

Do not add the secret before it is needed: a missing secret would make the rewrite hand GitHub an
empty token and break the fetch that works today.

## Verifying the gate fails

CI must fail when a core test fails (the third acceptance criterion of #101). Because the
implementation branch was never pushed, the lead verifies it after pushing:

```sh
gh repo set-default heyimteee/glance   # once
git switch -c ci-fail-proof renewal/101-linux-ci
cat >> crates/glance-core/tests/notch_machine.rs <<'EOF'

#[test]
fn ci_gate_fails_on_a_deliberate_red() {
    assert_eq!(2 + 2, 5, "deliberate CI probe");
}
EOF
git commit -am "test: deliberate CI failure probe"
git push -u origin ci-fail-proof
gh pr create --draft --base renewal/integration \
  --title "CI failure probe (do not merge)" --body "Deliberate red for #101."
gh pr checks --watch
```

Expected: the `rust` job fails at `cargo test -p glance-core`, the log names
`ci_gate_fails_on_a_deliberate_red`, and the PR check is red. Close the PR and delete the branch
afterwards. A push to `renewal/integration` directly would also run (and fail) the same job, but a
pull request keeps the integration branch clean.

## Verifying the notch gate fails

Break a rule the notch scenarios depend on and run the local command:

```sh
# crates/glance-core/src/machine.rs: NotchConfig::default().hover_delay 100 ms -> 500 ms
./scripts/check-logic.sh
# LOGIC VERDICT: FAIL ... (cargo test -p glance-core --locked)
# the log names default_edge_hover_delay_is_100_ms

GLANCE_E2E_DRIVER=core cargo test -p glance-e2e --test notch_e2e --locked
# also exits 101; the log names the whole-notch scenarios that depend on the delay
```

The branch for #159 observed this on 2026-12-08: the local command exited 101 at the core step,
`cargo test -p glance-e2e --test notch_e2e --locked` exited 101, and the notch log named
`a_wake_armed_inside_the_band_synthesizes_a_hover_after_the_debounce` among others. `fmt` and both
clippy commands stayed green, so the failure came from the test steps. The change was reverted and
never committed.

## Verifying the docs gate fails

The fixture suite is the local red proof. It builds a green repository under a temporary
directory, mutates one fact per scenario, and asserts that `scripts/check-docs.sh` exits non-zero
with a message naming that fact:

```sh
bash scripts/tests/check-docs.test.sh
```

To prove the repository check itself is live, reintroduce a stale claim in a scratch copy and run
the check against it:

```sh
tmp=$(mktemp -d)
rsync -a --exclude .git --exclude target ./ "${tmp}/"
printf '\nGlance is a four-crate Rust workspace.\n' >>"${tmp}/README.md"
./scripts/check-docs.sh --root "${tmp}"   # exits 1, names the stale crate count
rm -rf "${tmp}"
```

The branch for #143 observed this red before the documentation was fixed: the first run named the
two `<<...>>` placeholders, the missing architecture page, the stale Rune URL, the abort
prescription, a ledger coverage mismatch under the initial equality rule, the scenario mismatch,
the missing ADR index and the stale Settings focus text. The ledger rule was then changed to
forbid hardcoded counts; after all the fixes the same command is green.
