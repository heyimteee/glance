# Architecture decision records

Every accepted decision that constrains the code, the release process or the repository
contracts has one ADR. Read the ADRs that touch the area before changing it; an implementation
that contradicts an ADR must amend the ADR in the same change.

| ADR | Title | Status | Date |
|---|---|---|---|
| [0001](0001-browser-media-adapter.md) | Browser & System Media via a lazy MediaRemote adapter | Accepted for v1.1 | 2026-11-25 |
| [0002](0002-media-session-truth.md) | Media session truth: one clock, one session, one artwork store | Accepted for v1.2; amended for v1.3 | 2026-11-26 |
| [0003](0003-focus-safety.md) | Focus safety: explicit keys, explicit Shelf, non-activating Settings | Accepted for v1.2; amended for v1.3, #97 and FAST-135 | 2026-11-27 |
| [0004](0004-data-root-isolation.md) | Data-root isolation by bundle identity | Accepted for v1.3.3 | 2026-12-03 |
| [0005](0005-virtual-input-session.md) | Virtual input session for background UI certification | Accepted for the #85 tooling; amended by FAST-135 | 2026-12-04 |
| [0006](0006-ceilings-policy.md) | One authoritative ceilings file; ceilings are never loosened silently | Accepted | 2026-12-06 |
| [0007](0007-ad-hoc-signing.md) | Ad-hoc signing is the accepted distribution posture | Accepted | 2026-12-06 |
| [0008](0008-versioning.md) | Versioning and the release sequence | Accepted | 2026-12-06 |
| [0009](0009-test-hooks-policy.md) | No harness, scene or QA code ships in the app | Accepted | 2026-12-06 |
| [0010](0010-harness-architecture.md) | Harness architecture: one typed seam, Rust orchestration, no hidden away runs | Accepted | 2026-12-06 |
| [0011](0011-diagnostic-log.md) | One structured, bounded, privacy-aware diagnostic log | Accepted | 2026-12-06 |
| [0012](0012-documentation-authority.md) | Documentation is authoritative; one source per checkable fact | Accepted | 2026-12-06 |
| [0013](0013-parallel-hidden-lanes.md) | Parallel hidden lanes: typed resources, session slots and one guard sampler | Proposed; runner side built, off by default | 2026-12-08 |
| [0014](0014-certification-vs-regression-detection.md) | Certification vs regression detection for gate performance (Stage Host) | Accepted; implementation in progress | 2026-12-14 |
| [0015](0015-native-ui-foundation.md) | Native UI foundation over Core Animation and AppKit | Accepted for prototype and Phase 4 foundation (2026-12-20; Design B chosen) | 2026-12-19 |

The next free number is **0016**. A new ADR uses the title form
`# ADR NNNN — Short decision`, carries `- Status:`, `- Date:` and the ticket or spec that decided
it, and states **How enforced** with a named test, script or CI job.
