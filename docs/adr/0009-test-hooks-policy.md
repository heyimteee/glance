# ADR 0009 — No harness, scene or QA code ships in the app

- Status: Accepted
- Date: 2026-12-06
- Ticket: #89 (renewal plan, ticket 01)
- Related: spec #88 decision 6; [ADR 0010](0010-harness-architecture.md); [ADR 0007](0007-ad-hoc-signing.md)

## Context

The v1.3.3 shipped binary is not the tested binary. `crates/glance-app/src/main.rs` is 77 %
harness, gate and scene code; the product holds 51 public `qa_*` functions, 96 distinct
`GLANCE_*` environment names, 605 `gate::`/`qa_`/`trace_mark`/`live_e2e` references and a
1,053-line `spawn_release_gate`. Scene fixtures and the 40-scene table live in the product binary
and are duplicated across crates. The test seam `PlatformBridge` is implemented only by
`FakePlatform`.

This couples test and production behaviour: a QA hook can change what the user sees, a gate env
var can be set in production, and the shipped app carries a second product's bugs. It is the
largest single contributor to the "the tested app is not the shipped app" finding (02-F1,
02-F12, 09-F6, 10-F23).

## Decision

1. **The release binary contains no harness, scene, QA or gate code.** No `qa_*` functions,
   no `GATE_*` prints, no scene fixtures, no harness entry mode, no behavioural test env vars.
2. **The harness is a separate executable.** It links the app library, not a copy of the app,
   and drives the product only through the typed protocol (ADR 0010). The app crate becomes a
   library plus a thin binary so this is possible.
3. **The product may keep only the seam, not the tests.** A compile-time dev feature compiles
   the protocol endpoint; release builds do not enable it. The Data Root guard and the
   diagnostic log are product code and stay.
4. **No behavioural `GLANCE_*` switch in release.** `GLANCE_DATA_DIR` may remain for the data
   root guard; `GLANCE_DIAG_REVEAL_PRIVATE` is a documented diagnostic opt-in; everything else
   is dev-only or deleted.
5. **The release gate runs the shipped binary.** The gate client observes it from outside for
   memory and latency; it does not re-enter through product hooks.

## Consequences

- The app shrinks and every allocation stops carrying counting-allocator and gate overhead.
- A gate cannot pass by taking a test-only path the user cannot take; a hidden-tier run is
  evidence about the same code the DMG contains.
- Test code that needs internal access moves to the harness library; some `qa_*` helpers become
  private implementation of `snapshot`/`act`, and the rest are deleted.
- The migration is staged: the old hooks stay until the protocol path is proven, then are
  deleted module by module. The release artifact check is the point of no return.

## How enforced

- A production-build check runs `strings` (or a symbol scan) on the release executable and fails
  on `qa_`, `GATE_`, `--glance-harness`, `GLANCE_SETTINGS_QA`, scene fixture names and the
  counting allocator.
- `scripts/check-architecture.sh` (Phase 7) fails if `glance-app` links a harness crate or if a
  product crate names a harness type.
- The gate manifest records the release binary's hash; `--final` consumes that record.
- `grep -c 'GLANCE_' crates/glance-app/src/main.rs` drops below 10 and
  `grep -c '^pub fn qa_' settings_window.rs` reaches 0 (10-F23's verification).

## Links

- Audit: [10-F23](../audit/2026-12/10-harness-gate.md#10-f23--96-env-vars-51-qa_-functions-and-a-2650-line-gate-harness-live-in-the-shipped-product),
  [02-F1](../audit/2026-12/02-app-composition.md),
  [02-F12](../audit/2026-12/02-app-composition.md),
  [09-F6](../audit/2026-12/09-test-architecture.md#09-f6--test-topology-is-inverted-the-untestable-module-is-the-one-with-the-most-test-scaffolding).
- Spec #88: decision 6; user stories 51–52.
