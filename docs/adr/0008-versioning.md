# ADR 0008 — Versioning and the release sequence

- Status: Accepted
- Date: 2026-12-06
- Ticket: #89 (renewal plan, ticket 01)
- Related: spec #88 decision 4; [ADR 0006](0006-ceilings-policy.md); [ADR 0010](0010-harness-architecture.md)

## Context

v1.3.3 was published as a patch while carrying a full Settings rewrite (+71.5k lines), a
9k-line harness and a 17.7 % binary growth. SemVer would call that at least a minor. The version
literal was hand-edited in at least five places (`Cargo.toml`, `bundle-macos.sh`,
`package-dmg.sh`, `verify-release-gate.sh` and the generated plist), v1.0/v1.1 have no tags,
`CHANGELOG.md` contains only v1.3.3, and tag messages differ in what they record (13-F12).

The renewal needs a version sequence the user can use for risk assessment: the safety release,
the foundation release and the notch release must be distinguishable, and a patch must mean
"fixes only".

## Decision

1. **SemVer.** `MAJOR.MINOR.PATCH`; a patch release contains fixes only and is cut from the
   previous tag with no feature commits. A release that changes a user-visible surface, adds a
   subsystem, or adds more than roughly 5,000 lines is at least a minor.
2. **The sequence is:**
   - **v1.3.4** — Phase 0 safety fixes plus the Settings clipping fix. Patch. Shipped only
     through the repaired gate. No features.
   - **v1.4.0** — the native UI foundation with Settings rebuilt on it. Minor.
   - **v1.5.0** — the notch on the foundation; Rune and Metal removed. Minor.
   Feature work is frozen for Phases 0–4; v1.3.4 gets only the fixes above.
3. **One version source.** `Cargo.toml` holds the version; the bundle, DMG, tag and changelog
   derive from one release manifest. No hand-edited second literal.
4. **Every release has a record.** An annotated tag names the version, date, gate commit, DMG
   SHA-256/size and (while it exists) the Rune rev; `CHANGELOG.md` has one Keep-a-Changelog
   entry per release, including the historical v1.0/v1.1 gaps, marked as reconstructed.
5. **A certification precedes a release.** `--final` verifies the records for the exact commit;
   the release consumes a certification token rather than declaring its own pass (ADR 0006,
   ADR 0010).

## Consequences

- A patch release can no longer carry a rewrite; the v1.3.3 class of release is not repeated.
- The Settings foundation and the notch each get a minor and a user review checkpoint, matching
  the phase plan.
- The version appears once in source; the manifest and tag carry the evidence.
- Historical v1.0/v1.1 are documented as gaps, not backfilled with invented hashes.

## How enforced

- `scripts/check-release.sh <tag>` (Phase 1/7) asserts that `Cargo.toml`, the manifest, the tag
  message and the DMG hash agree.
- The release ticket checklist names the expected version and refuses a patch with feature
  commits (freeze rule).
- A changelog check fails when a released version has no entry.
- CI runs the check on tag push once the Linux CI ticket lands.

## Links

- Audit: [13-F12](../audit/2026-12/13-project-process.md#13-f12--versioning-and-the-release-record-are-incomplete),
  [13-F6](../audit/2026-12/13-project-process.md#13-f6--adrs-miss-every-load-bearing-decision-and-are-written-after-the-fact)
  item 8, [13-F7](../audit/2026-12/13-project-process.md#13-f7--release-certification-is-manual-self-attesting-and-unenforced).
- Spec #88: decision 4; "Phases and releases"; user story 70.
