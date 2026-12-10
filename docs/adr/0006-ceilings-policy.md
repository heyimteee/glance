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
4. **The approved values are** (recorded here as the approval of 2026-12-08; `release.toml` is
   what the gate reads):
   - Settings memory: **28-33 MB open / 24.4-29.4 MB closed / 0 MB graphics**.
   - Settings media first switch: **≤ 17 ms and ≤ 1 dropped frame**.
   - Settings Preview: **≤ 28 ms and ≤ 3 dropped frames**.
   - Notch memory: **Deep Dormant 18-23 MB / Warm Dormant 22-27 MB / Compact Pill 30-35 MB /
     Expanded Notch 46-51 MB** (warmed Deep Dormant 30-35 MB).
5. **Tier honesty.** Hidden-tier memory is **deferred** to the visible tier, never filtered or
   silently passed. A final certification requires the visible record; a hidden run cannot
   certify absolute memory.
6. **No number lives twice.** README, CHANGELOG, ADRs and issues link to `release.toml` or to
   the certification record instead of restating a limit. Removing fragile Settings machinery
   that costs milliseconds is measured and brought to the user before acceptance.

Amendment 2026-12-08 (FAST-135, user approval "go with everything"): the hidden memory stage
leaves the gate; it never certified a ceiling anyway. The memory and latency rules, sample
windows, ceilings and what counts as a failure are unchanged, and the visible record still
certifies. `--final --visible-only` verifies that record and proves the hidden tier from stored
verdicts instead of re-running it. The visible Settings stage runs at the **shipped window
level**: no `GLANCE_SETTINGS_ABOVE_DISCORD` and no peer-level override. The record stores
`visible_memory.window_level = shipped`, and `check` refuses a record from an override run.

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
  fails if the Media 17/1 and Preview 28/3 values are edited without this ADR.
- `tools/vsession/tests/test_final_verifies_record.py` proves `--final` verifies the record
  without an away run and refuses an environment ceiling (REG-197), and that
  `--final --visible-only` refuses a hidden or recalibrating combination and requires the
  stored proof before anything visible.
- `scripts/tests/test_visible_only.py` proves on Linux that the visible-only path starts the
  visible memory stage and no hidden gate/soak, and that a failed proof starts nothing.
- `tools/vsession/tests/test_calibration.py` proves the visible log needs `GATE done`, every
  certified number (first switch, preview, idle) and the shipped window level; a missing or
  `None` number is refused on write and on check.
- `tools/vsession/tests/test_memory_tier.sh` proves a hidden memory failure stays in the
  evidence as deferred, is never reported as `memory_passed`, and that a >10 MB hidden delta
  does not pass or fail the comparison; `scripts/vsession-memory-overhead.py` records the
  paired hidden spread and, with a same-build visible log, the measured offset
  (`tools/vsession/docs/HIDDEN-MEMORY.md`).
- `reg_147` and `reg_187` keep the exception and hidden-memory rules honest until the new gate
  replaces them.
- A stale ceiling in README/CHANGELOG is a `check-docs.sh` failure once that script lands.

## Visible Settings at the shipped level

The visible Settings stage is the one that certifies. It runs `scripts/gate-settings.sh` with the
shipped window levels, not with `GLANCE_SETTINGS_ABOVE_DISCORD`/`GLANCE_PEER_LEVEL`: the override
would hold the panel at the harness level in every state and hide the real level change that the
latency checks measure. `away.window-order` and `away.final` follow the same rule. The hidden
Settings stage remains structural evidence only, and its timing half is deferred to this visible
stage.

## Links

- Audit: [13-F6](../audit/2026-12/13-project-process.md#13-f6--adrs-miss-every-load-bearing-decision-and-are-written-after-the-fact),
  [13-F7](../audit/2026-12/13-project-process.md#13-f7--release-certification-is-manual-self-attesting-and-unenforced),
  [10-F2](../audit/2026-12/10-harness-gate.md),
  [11-F4](../audit/2026-12/11-performance-efficiency.md#11-f4--settings-idle-cpu-exceeds-the-written-ceiling-and-v133-stopped-certifying-the-ceiling-p1),
  [11-F21](../audit/2026-12/11-performance-efficiency.md).
- Spec #88: decision 8; user stories 67–68.

## Amendment 2026-12-08: memory limits are ranges (floor and maximum)

The user asked, verbatim: "update memory limits to be a range x-y so that it is more flexible".
The first ranges were too tight, so the user set the size and the development rule, verbatim:
"that's too tight, give 5MB of plus in ceil. but during development you must seek the floor as
much as possible".

A memory limit is now a **range**. The **floor** is what Glance builds for: below the floor is
good, never a failure. The **maximum** is the floor + 5 MB and only decides whether a release is
blocked. A reading above the floor but at or below the maximum passes and is reported with its
number and distance to the floor (`GATE_RANGE ... over_floor_mb=..`); a reading above the
maximum fails exactly as before. The Settings gate's `GATE fail=target7 ... ceiling=..` line
keeps naming the maximum, so every existing reader still enforces the right number.

| Limit | Floor | Maximum |
|---|---|---|
| Settings open | 28 MB | 33 MB |
| Settings closed | 24.4 MB | 29.4 MB |
| Deep Dormant | 18 MB | 23 MB |
| Warm Dormant | 22 MB | 27 MB |
| Compact Pill | 30 MB | 35 MB |
| Expanded Notch | 46 MB | 51 MB |
| Warmed Deep Dormant | 30 MB | 35 MB |
| Settings graphics | 0 MB (not a range: 0 means no GPU device) | 0 MB |

The range is standing, not bound to one version: the v1.3.5-only 29 MB exception is gone.
`crates/glance-core` carries one typed range (floor, maximum) and one classification (`within`,
`above_floor`, `over`), used by both `ReleaseGateMetrics::evaluate` and the Settings gate. The
calibration record stores the floor, the maximum and the verdict for each memory row, and the
settings digest covers both numbers, so a range change retires a stale record.

**Development rule.** A change must not move a memory reading up towards the maximum without a
measured reason. Work above the floor is reported with its number and a ticket; lower than the
floor is the goal. The maximum is a release gate, not a target. Graphics stays exactly 0 MB,
and deltas (churn, residual, spread, growth between closes), latency, CPU and fd limits are not
ranges and are unchanged.

Nothing else changes. #176 stays open: it finds and removes the extra open-Settings memory, and
the floor remains its goal.

## Amendment 2026-12-10: Preview visible latency 28 ms (temporary, #120)

The user accepted the #120 `.lazy_gpu(true)` cold-first-Preview trade-off on 2026-12-10
(10:48 +07), verbatim: "i accept. we will replace this completely on 1.5.0 nevertheless, so
its cool."

`settings.latency.preview_ms` in `release.toml` therefore moves from 18 ms to **28 ms** as a
Preview-only, temporary exception until v1.5.0 removes Rune/Metal. Preview dropped frames
stay **≤ 3**, and every other ceiling is unchanged: Media first switch ≤ 17 ms / ≤ 1 dropped
frame, Tab 2 (standard switch) 9 ms / 0 drops, all memory ranges and floors, and graphics
0 MB. When v1.5.0 removes Rune/Metal this exception expires and the Preview ceiling is
revisited under a new user decision; it does not become the standing Preview ceiling by
default.
