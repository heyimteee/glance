# ADR 0012 — Documentation is authoritative: one source per checkable fact

- Status: Accepted
- Date: 2026-12-06
- Ticket: #143 (renewal plan, ticket 56); parent spec #88
- Related: [ADR 0006](0006-ceilings-policy.md), [ADR 0008](0008-versioning.md),
  [ADR 0003](0003-focus-safety.md); audit [13-F4](../audit/2026-12/13-project-process.md#13-f4--documentation-is-not-authoritative-the-stale-plan-caused-a-shipped-bug)

## Context

The v1.3.3 audit found README, CHANGELOG and `implementation_plan.md` disagreeing with the code
and with each other on the crate count, the Rune source and revision, the release panic
strategy, the regression-ledger size, the Settings ceiling, the memory targets and the parity
scenario count. The stale plan still prescribed an aborting release profile — the exact setting
that made every `catch_unwind` guard inert in the v1.3.0 crash (REG-143) — and still carried
template placeholders for a shipped release. The plan was also linked from the README as "Architecture
Plan", so a reader had no way to tell history from current guidance.

The root cause is not a missing paragraph. It is that a document is edited by hand per release,
numbers live in several places, and nothing fails when one drifts.

## Decision

1. **Current facts live in one place each.** `docs/architecture.md` is the current architecture
   page. `Cargo.toml` is the crate list, the Rune pin and the release profile. `release.toml` is
   the ceiling contract; [ADR 0006](0006-ceilings-policy.md) records the approval.
   `docs/regressions.md` is the only regression ledger and stores no count.
   `crates/glance-e2e/tests/notch_e2e.rs` is the parity suite. README links to them; it does not
   restate a count, a pin or a ceiling.
2. **Historical notes are marked, not rewritten.** The frozen v1 plan moves to
   `docs/history/v1-plan.md` with a "do not follow" banner. Release certification notes and
   working dossiers keep their measurements and wording, but say which release they describe.
   `docs/audit/2026-12` is frozen evidence.
3. **A stale fact fails a check.** `scripts/check-docs.sh` checks the facts with a mechanical
   source: placeholders, the crate table and README count, the Rune URL and revision, the panic
   strategy, the approved ceilings in ADR 0006 and any current README Settings ceiling against
   `release.toml`, the absence of hardcoded ledger counts (`--ledger-summary` prints them), the
   parity scenario count, the ADR index, dead relative links, local workspace paths and the
   retired Settings focus contract from #97.
4. **CI runs the check.** The `docs` job in `.github/workflows/ci.yml` runs the fixture suite
   (`scripts/tests/check-docs.test.sh`) and then the repository check. Fixtures prove each rule
   can fail, including the `docs/audit` exemption.
5. **No local workspace paths in current docs.** Current docs name repository-relative paths
   only. Historical evidence may keep the path it was written with.
6. **A new checkable fact adds a rule.** When a fact gains a machine-readable source, add it to
   `scripts/check-docs.sh` in the same change that introduces the fact. A fact without a source
   is prose, not a contract.

## Consequences

- README, CHANGELOG and the architecture page cannot silently contradict `Cargo.toml`,
  `release.toml` or the ledger; CI names the stale line.
- The docs check does not try to check every sentence. It checks the facts that are cheap and
  unambiguous today; the ceiling rule and the ledger summary are mechanical because their
  sources exist.
- Historical release notes remain usable as evidence without being treated as the current
  contract.
- A reader who follows the old plan reaches a banner that points at the current architecture,
  ceilings and changelog instead of a pre-v1 design.

## How enforced

- `.github/workflows/ci.yml` job `docs`: `bash scripts/tests/check-docs.test.sh` and
  `./scripts/check-docs.sh`.
- `scripts/check-docs.sh --ledger-summary` prints observed-red, unproven and total counts. The
  fixture suite asserts that output, that only `observed red` counts as verified, and that a
  reintroduced hardcoded count fails.
- The ceiling rule compares ADR 0006's approved values and a current README Settings ceiling with
  `release.toml`; the fixture mutates each side and observes red.
- `scripts/tests/check-docs.test.sh` mutates a green fixture for every rule and observes red;
  the frozen audit fixture contains forbidden text and must still pass.
- The docs check was run red on this ticket's base before the documentation was fixed, and
  green after; the red output named the stale facts from 13-F4.
