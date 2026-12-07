# ADR 0010 — Harness architecture: one typed seam, Rust orchestration, no hidden away runs

- Status: Accepted
- Date: 2026-12-06
- Ticket: #89 (renewal plan, ticket 01)
- Related: spec #88 decisions 5, 6, 7; [ADR 0005](0005-virtual-input-session.md); [ADR 0009](0009-test-hooks-policy.md); [ADR 0006](0006-ceilings-policy.md)

## Context

The v1.3.3 harness is seven languages, about thirty scripts, 72 log-parse sites, 51 `qa_*`
functions, 96 `GLANCE_*` env names and a `--final` that both verifies a calibration record and
re-runs a 25-minute away ceremony. It reverse-engineers state from stdout, AppKit object graphs
and text logs because the product has no typed runtime state to assert against. It cannot see an
incomplete Settings page, it certifies opacity rather than content, and it has its own
regression history (31 % of the ledger is test-side bugs). See 10-F23, 10-F24, 09-F1, 09-F6 and
09-F7.

The renewal must keep the things that work — the virtual input session (ADR 0005), the hidden
tier and the real-cursor evidence — while removing the ad-hoc surface and the self-attestation.

## Decision

1. **One typed product↔harness seam.** The product serves `snapshot`, `act` and `wait` as typed
   line-delimited JSON over a local socket: `snapshot` returns product-authored state (windows,
   focus, Settings page/rows/controls, notch phase, memory, metrics), `act` applies one typed
   command, `wait` waits for a predicate with a timeout. The harness never scrapes logs, AX
   trees or `qa_*` functions for state.
2. **Invariants after every step.** Geometry, visibility, focus, liveness and certifiable memory
   are checked after each `act`; a violation fails the step and attaches the snapshot. Page
   completeness is an invariant, not a scenario assertion.
3. **Rust orchestration; no new Swift.** The harness is a separate executable that links the app
   library. Orchestration moves to Rust over time; no new Swift is written. This supersedes
   ADR 0005's choice of a Swift scenario runner; ADR 0005's virtual input session, routing model
   and dylib remain. The small in-process ObjC/C injection piece stays, and the existing Swift
   tooling is migrated or retired as the protocol replaces it.
4. **The gate keeps running the shipped binary.** The release gate distinguishes the harness
   executable from the release artifact: memory and latency are measured on the shipped app,
   not on a test build. `--final` verifies recorded evidence and does not re-run the away
   ceremony.
5. **No VM and no second account.** The hidden tier is the default. Visible and real-cursor
   runs happen only when needed, only after explicit user approval in chat, and only through
   the away path with a recorded token. "Halt" stops everything.
6. **Records bind to the environment, not the app build.** A calibration record is keyed to the
   macOS build, hardware/display, tool binaries and protocol version, so an app rebuild does not
   force a 25-minute recalibration; a harness semantic change does.
7. **Scenarios are data.** A scenario is a named sequence of steps plus required paths and
   expected state; one seeded explorer walks the same model. No bespoke scenario code per check.

## Consequences

- The harness surface becomes one interface; `qa_*`, `GATE_*` prints, log parsing and behavioural
  env vars are deleted as the protocol lands.
- Hidden tier is functional (flow, invariants, leak slope); visible/real tiers are authoritative
  for pixels, absolute memory and latency.
- An away run is a deliberate, approved event with a record, not a routine step. The product can
  be developed and most checks run while the user is present.
- The migration is staged (dual-publish, port readers, port scenarios, port routing, fix the
  record) so the app stays shippable; see the audit's migration path.
- A future signing change that removes injection (ADR 0007) must replace the input seam in the
  same decision.

## How enforced

- The protocol has a schema version in every `snapshot`; a client/server mismatch fails the run.
- The gate manifest records the protocol version, macOS build, hardware/display and tool hashes;
  `--final` refuses a record whose key does not match.
- A release-artifact check (ADR 0009) proves the harness is not in the shipped binary.
- The away path is one module (`AwaySession`) and requires the approval token; a test fails if a
  new call site can activate the user's apps, move the real cursor or reconfigure a display.
- `docs/regressions.md` records the tier for every check, and the gate prints one token and one
  stage table instead of prose "PASSED" lines.

## Links

- Audit: [10-F23](../audit/2026-12/10-harness-gate.md#10-f23--96-env-vars-51-qa_-functions-and-a-2650-line-gate-harness-live-in-the-shipped-product),
  [10-F24](../audit/2026-12/10-harness-gate.md#10-f24--evidence-is-heavy-unindexed-and-not-reproducible-the-structured-channel-is-thrown-away),
  [09-F1](../audit/2026-12/09-test-architecture.md#09-f1--the-suite-cannot-see-an-incomplete-native-settings-pane-the-users-bug-class),
  [09-F7](../audit/2026-12/09-test-architecture.md#09-f7--31-of-the-regression-ledger-is-test-side-bugs-the-harness-is-a-second-product).
- Spec #88: decisions 5–7; user stories 62–66 and 71.
- [ADR 0005](0005-virtual-input-session.md) — the virtual input session this architecture keeps.
