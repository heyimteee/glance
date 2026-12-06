# Architecture (current)

This page is the current architecture of the Glance workspace. It exists so that a reader does
not have to infer the shape of the repository from a released binary or an old plan. Every fact
here has one source; [`scripts/check-docs.sh`](../scripts/check-docs.sh) checks the mechanically
checkable ones in CI.

## Workspace

Glance is a five-crate Rust workspace (edition 2024, Rust 1.100). `Cargo.toml` at the repository
root is the crate-list authority.

| Crate | Responsibility |
|---|---|
| `glance-core` | Domain state machines, notch and display geometry, media/playback truth, Shelf, calendar, settings model, data root, diagnostics and the `PlatformBridge` seam with its fake platform. It still borrows Rune's state-machine types and `procwatch` for gauges; #68 and the layering work remove those dependencies. |
| `glance-macos` | macOS adapters through `objc2`: display, hover, media, calendar, battery, drop, Quick Look, AirDrop, data root and app identity. It also owns the native AppKit Settings window, the Core Animation media-time overlay and the status item. |
| `glance-ui` | Declarative Rune views: the concave notch shell, compact pill, Home, Shelf and Calendar surfaces. Renderer-independent behaviour is tested through `glance-e2e`, not here. |
| `glance-app` | Accessory entrypoint and composition root. Today it also contains the verification and release-gate runner; the harness split moves that code to a dev-only crate. |
| `glance-e2e` | Renderer-independent notch parity seam (`NotchDriver`). It is a dev-dependency of `glance-app` and ships in no product binary. |

Dependency direction today (there are no cycles):

```text
glance-app -> glance-ui, glance-macos, glance-core, glance-e2e (dev)
glance-ui  -> glance-core
glance-macos -> glance-core
glance-e2e -> glance-core
```

The dependency rule and the crate split are being tightened by the renewal; this page records
what the manifests say now, not the destination. When the layering changes, update this table in
the same change as `Cargo.toml`.

## Rune pin

Glance uses the `heyimteee/rune` fork:

- repository: <https://github.com/heyimteee/rune>
- revision: `81a476506c1b367ae6b24a5d32f8b6a06e51971f`
- crates: `rune`, `rune-core`, `rune-motion`, `rune-text`, `procwatch`, plus the three
  `[patch.crates-io]` entries (`parley_engine`, `wgpu-hal`, `winit`).

`Cargo.toml` is the source of the URL and revision. A bump edits that file once per crate name,
updates `Cargo.lock`, and runs the Linux core suite plus the macOS workspace suite.

## Release profile

The release profile uses `panic = "unwind"`. AppKit and Objective-C callbacks run inside
`catch_unwind` (`objc_guard`); an aborting profile would make every one of those guards inert, so
a contained Rust panic would end the process. That is the REG-143 failure. `Cargo.toml` is the
source; [the regression ledger](regressions.md) records the incident.

## Memory and timing contract

Approved ceilings live in [ADR 0006](adr/0006-ceilings-policy.md), not in this page, the README or
a release note. The gate-manifest ticket (#108) makes one committed file authoritative and wires
the gate to it; until that lands, the ADR is the reference and the gate/telemetry constants are
being reconciled to it. Report a mismatch rather than treating a stale constant as the contract.
Do not restate a ceiling here: link to the ADR.

## Verification

- `docs/regressions.md` is the only regression ledger. Its header computes its own coverage from
  the table; this page does not repeat the count.
- `crates/glance-e2e/tests/notch_e2e.rs` is the parity suite. Parity scenarios: **45** in that file.
- `cargo test -p glance-core` runs on Linux. `glance-macos`, `glance-ui`, `glance-app` and the
  live/hidden/visible tiers need the reference Mac.
- The release gate and its evidence are described in [ADR 0010](adr/0010-harness-architecture.md)
  and the release history; they are not restated here.

## Documentation sources

| Fact | Source | Checked by |
|---|---|---|
| crate list | `Cargo.toml` | `scripts/check-docs.sh` crate table and README count |
| Rune URL and revision | `Cargo.toml` | `scripts/check-docs.sh` |
| release panic strategy | `Cargo.toml` | `scripts/check-docs.sh` |
| memory and timing ceilings | [ADR 0006](adr/0006-ceilings-policy.md) | human review until #108 wires the gate manifest; report a mismatch, do not copy a constant |
| regression entries and red evidence | [docs/regressions.md](regressions.md) | `regression_guards` and the ledger coverage line |
| parity scenario count | `crates/glance-e2e/tests/notch_e2e.rs` | `scripts/check-docs.sh` |
| current Settings focus contract | [ADR 0003](adr/0003-focus-safety.md) | `scripts/check-docs.sh` stale-claim check and the hidden-tier scenario |
| release history | [CHANGELOG.md](../CHANGELOG.md) and [docs/history/v1-plan.md](history/v1-plan.md) | historical; marked and not rewritten |

## Historical documents

- [docs/history/v1-plan.md](history/v1-plan.md) is the frozen v1 plan plus its release deltas.
  It is evidence, not guidance.
- [docs/audit/2026-12](audit/2026-12/README.md) is the frozen December 2026 audit. Its findings
  describe the tree at the audit commit.
- Working dossiers under `docs/` (for example the Settings status file) are historical evidence
  for the release that produced them.
