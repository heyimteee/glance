# ADR 0007 — Ad-hoc signing is the accepted distribution posture

- Status: Accepted
- Date: 2026-12-06
- Ticket: #89 (renewal plan, ticket 01)
- Related: spec #88 decision 15; [ADR 0009](0009-test-hooks-policy.md); [ADR 0010](0010-harness-architecture.md)

## Context

Glance is signed ad hoc: `scripts/bundle-macos.sh` runs `codesign --force --sign -` and
`--deep`, with no hardened runtime, no entitlements file and no notarization. An ad-hoc
signature has no stable Team ID; TCC keys Calendar and Apple Events grants to the code
requirement, so every new build can invalidate them. The product carries a workaround,
`auth_trusted` in `calendar_worker.rs`, for a prompt that reports success while a later TCC read
still says NotDetermined.

The same posture is what lets the v1.3.3 virtual-session harness inject a dylib into a dev
build (ADR 0005). A Developer ID plus hardened runtime would stabilise TCC and block that
injection; it would also add a paid account, a notarization step and a new harness seam.

The audit records the current middle ground — ad-hoc **with** production-open injection seams —
as the worst combination (12-F14, 13-F6 item 9).

## Decision

1. **Signing stays ad-hoc.** Glance does not move to Developer ID, hardened runtime or
   notarization in the renewal. This is a user decision (spec #88 decision 15), not an
   oversight.
2. **TCC re-grants are documented, not "fixed".** After an update the user may need to grant
   Calendar and Apple Events again. That is release-note information, not a regression; it must
   not be added to `docs/regressions.md` as a bug.
3. **The injection seam becomes dev-only.** The harness dylib and the behavioural `GLANCE_*`
   switches exist only in dev/test builds because no harness code ships in the release binary
   (ADR 0009). Production is ad-hoc but not production-open.
4. **No entitlements are invented.** If a future feature needs one, it gets its own ADR with
   the exact entitlement and the TCC consequence.
5. **A signing change is a new decision.** Moving to Developer ID, hardened runtime or
   notarization requires a superseding ADR and a different harness seam; it cannot be slipped
   into a release build.

## Consequences

- Every user update may re-prompt for Calendar/Apple Events. The bundle id stays
  `com.heyimteee.glance`; the data root is unaffected.
- `spctl --assess` is expected to fail for an ad-hoc app; the release checklist records that as
  expected, not as a gate failure.
- The macOS harness can keep using the dev-build injection seam without weakening the shipped
  app. A future signing change breaks that seam and must replace it in the same ADR.
- Ad-hoc signing is a local-utility posture: any local process can still influence a dev build.
  The release binary is built without the harness entry point and without the adapter-dir
  override.

## How enforced

- `scripts/bundle-macos.sh` keeps `codesign --sign -`; a release check asserts the shipped app
  is ad-hoc and that `spctl --assess` failure is recorded, not treated as a product failure.
- A production-build check (the `strings`/symbol check from ADR 0009) proves the harness dylib
  entry point and behavioural env switches are absent from the release binary.
- `GLANCE_MEDIAREMOTE_ADAPTER_DIR` and the other dev-only overrides are compiled out of release
  builds; a test asserts they have no effect there (12-F14's verification).
- The release notes template includes the "re-grant Calendar after updating" line.

## Links

- Audit: [12-F14](../audit/2026-12/12-reliability-safety.md#12-f14--security-posture-is-unowned-ad-hoc-signing-no-hardened-runtime-no-entitlements-env-overridable-adapter---deep),
  [13-F6](../audit/2026-12/13-project-process.md#13-f6--adrs-miss-every-load-bearing-decision-and-are-written-after-the-fact)
  item 9.
- Spec #88: decision 15; out-of-scope "Developer ID signing and notarization".
