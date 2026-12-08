# ADR 0006 — One authoritative ceilings file; ceilings are never loosened silently

- Status: Accepted
- Date: 2026-12-06
- Ticket: #89 (renewal plan, ticket 01)
- Related: spec #88 decision 8; [ADR 0008](0008-versioning.md); REG-147, REG-179, REG-187

## Context

The approved memory and latency ceilings are the contract between the product and the user.
By v1.3.3 they existed in at least five places and disagreed:

- `scripts/verify-release-gate.sh` held the stage tuples and read
  `GLANCE_GATE_OPEN_MB`/`GLANCE_GATE_CLOSE_MB`, so a run could raise its own limit;
- `crates/glance-core/src/telemetry.rs` held `V1MemoryCeilings`, which explained the numbers
  differently from the README;
- the README still said 55 MB for Settings while the code enforced 28/24.4 MB;
- REG-147 recorded an undocumented exception, REG-179 recorded a branch loosening Media
  drops 1→2 and Preview drops 3→4 without a user decision, and REG-187 recorded hidden memory
  being certified against visible ceilings instead of being deferred.

The audit's finding is that a ceiling which can be edited, overridden or restated is not a
ceiling (13-F6, 13-F7, 10-F2, 11-F4, 11-F21).

## Decision

1. **One committed file is authoritative.** The repository root `release.toml` is the only
   source of ceilings, stage budgets and named exceptions. It landed with #108 and the
   approval of 2026-12-06. `crates/glance-core/build.rs` compiles it into the product gate and
   `scripts/release_ceilings.py` reads it for the shell gate; neither side has a fallback
   number. Every key is required, so a deleted line fails the build and the gate by name.
2. **`--final` cannot override it.** `--final` reads `release.toml`; no environment variable may
   raise, disable or replace a ceiling in a final run. `scripts/check-release.sh` refuses
   `GLANCE_GATE_OPEN_MB` and `GLANCE_GATE_CLOSE_MB` before any measurement, and the product
   gate refuses the same names when `GLANCE_GATE_MODE=final`. Development and exploratory runs
   may still use a local override, but the resulting run is not a certification.
3. **Ceilings change only with the user.** A change requires an explicit user decision in chat,
   a dated amendment to this ADR, and a `release.toml` diff in the same change. A measurement
   that cannot meet a ceiling is reported to the user with its cost; it is not reclassified as
   advisory. A named, dated, user-approved **exception** is the only other path.
4. **The approved values are** (recorded here as the approval of 2026-12-06; `release.toml` is
   what the gate reads):
   - Settings memory: **29 MB open / 24.4 MB closed / 0 MB graphics**. 29 is for v1.3.5 only; the
     standing open limit is 28 MB (amendment 2026-12-08 below).
   - Settings media first switch: **≤ 17 ms and ≤ 1 dropped frame**.
   - Settings Preview: **≤ 18 ms and ≤ 3 dropped frames**.
   - Notch memory: **Deep Dormant 18 MB / Warm Dormant 22 MB / Compact Pill 30 MB /
     Expanded Notch 46 MB**.
5. **Tier honesty.** Hidden-tier memory is **deferred** to the visible tier, never filtered or
   silently passed. A final certification requires the visible record; a hidden run cannot
   certify absolute memory.
6. **No number lives twice.** README, CHANGELOG, ADRs and issues link to `release.toml` or to
   the certification record instead of restating a limit. Removing fragile Settings machinery
   that costs milliseconds is measured and brought to the user before acceptance.

## Consequences

- A gate run either matches `release.toml` or fails; an exception is visible in one place with
  its reason and date.
- The release checklist gains one check: the calibration record's ceilings digest equals the
  committed file. A ceiling change retires the record with the reason (`ceilings changed:
  <key>`), so a certification cannot silently reuse limits that were measured under different
  numbers.
- A future performance change cannot silently "make the gate pass" by editing a constant; the
  change is visible in `release.toml` and must be measured and approved.
- The old env overrides are gone: a final run refuses them. `V1MemoryCeilings` now delegates to
  the compiled file, and the Settings Memory tab's advisory 55 MB display budget is named
  `SETTINGS_BUDGET_MB` so it cannot be mistaken for the certifying ceiling.

## How enforced

- `release.toml` is read by the gate; `scripts/check-release.sh` asserts that the
  certification record's ceilings digest matches the committed file.
- `crates/glance-core/tests/ceilings.rs` pins the approved values and proves the compiled
  constants equal the file; `tools/vsession/tests/test_release_ceilings.py` proves the shell
  parser reads the same file and maps every gate stage to it.
- `crates/glance-core/tests/regression_guards.rs::reg_179_switch_and_preview_ceilings_stay_user_approved`
  fails if the Media 17/1 and Preview 18/3 values are edited without this ADR.
- `tools/vsession/tests/test_final_verifies_record.py` proves `--final` verifies the record
  without an away run and refuses an environment ceiling (REG-197).
- `tools/vsession/tests/test_memory_tier.sh` proves a hidden memory failure stays in the
  evidence as deferred, is never reported as `memory_passed`, and that a >10 MB hidden delta
  does not pass or fail the comparison; `scripts/vsession-memory-overhead.py` records the
  paired hidden spread and, with a same-build visible log, the measured offset
  (`tools/vsession/docs/HIDDEN-MEMORY.md`).
- `reg_147` and `reg_187` keep the exception and hidden-memory rules honest until the new gate
  replaces them.
- A stale ceiling in README/CHANGELOG is a `check-docs.sh` failure once that script lands.

## Links

- Audit: [13-F6](../audit/2026-12/13-project-process.md#13-f6--adrs-miss-every-load-bearing-decision-and-are-written-after-the-fact),
  [13-F7](../audit/2026-12/13-project-process.md#13-f7--release-certification-is-manual-self-attesting-and-unenforced),
  [10-F2](../audit/2026-12/10-harness-gate.md),
  [11-F4](../audit/2026-12/11-performance-efficiency.md#11-f4--settings-idle-cpu-exceeds-the-written-ceiling-and-v133-stopped-certifying-the-ceiling-p1),
  [11-F21](../audit/2026-12/11-performance-efficiency.md).
- Spec #88: decision 8; user stories 67–68.

## Amendment 2026-12-08: Settings open memory, v1.3.5 only

The user allowed v1.3.5 to use up to **29 MB** with Settings open instead of 28 MB, for that release
only. Asked whether it may go "up to 29 MB instead of 28, for this release only", they answered
"yes it may." Reason: in the same visible session v1.3.4 read 28.05 MB and v1.3.5 28.28 and
28.44 MB, so the limit could block the keyboard fix (#155) by run-to-run variation.

Nothing else changes: closed memory stays at 24.4 MB, graphics at 0 MB, and every latency and
notch ceiling is the same. The measurement is the same. The standing limit is still 28 MB:
`crates/glance-core/tests/ceilings.rs` fails any other version that keeps 29. #176 finds and
removes the extra memory.
