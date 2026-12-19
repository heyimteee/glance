# Architecture (current)

This page is the current architecture of the Glance workspace. It exists so that a reader does
not have to infer the shape of the repository from a released binary or an old plan. Every fact
here has one source; [`scripts/check-docs.sh`](../scripts/check-docs.sh) checks the mechanically
checkable ones in CI.

## Workspace

Glance is a nine-crate Rust workspace (edition 2024, Rust 1.100). `Cargo.toml` at the repository
root is the crate-list authority.

| Crate | Responsibility |
|---|---|
| `glance-design` | Pure std-only design foundation: authoritative semantic color tokens, typography, spacing/radii, Core Animation motion parameters, geometry, exact shape containment (concave notch silhouette) and semantic icons. Zero external dependencies. |
| `glance-core` | Domain state machines, notch and display geometry, media/playback truth, Shelf, calendar, settings model, data root, diagnostics and the `PlatformBridge` seam with its fake platform. It still borrows Rune's state-machine types and `procwatch` for gauges; #68 and the layering work remove those dependencies. |
| `glance-macos` | macOS adapters through `objc2`: display, hover, media, calendar, battery, drop, Quick Look, AirDrop, data root and app identity. It also owns the native AppKit Settings window, the Core Animation media-time overlay and the status item. |
| `glance-ui` | Declarative Rune views: the concave notch shell, compact pill, Home, Shelf and Calendar surfaces. Renderer-independent behaviour is tested through `glance-e2e`, not here. |
| `glance-ui-native` | Native backends and event-driven surface runtime for the shared pure UI kernel: keyed AppKit control handles, Core Animation layers with exact notch `CGPath`, a headless recording backend and `SurfaceSession` live-binding dispatch. |
| `glance-app` | Accessory library entrypoint and composition root (`glance_app::run`); the thin `main.rs` calls it and the shipped library carries no harness or scene code. |
| `glance-harness` | Dev-only harness binary linking the `glance-app` library: scene fixtures, headless/soak/release-gate drivers, live e2e and probes. Ships in no product binary. |
| `glance-e2e` | Renderer-independent notch parity seam (`NotchDriver`). It is a dev-dependency of `glance-app` and ships in no product binary. |
| `glance-gate` | Dev-only Gate runner. Stages are data; `plan` is pure and runs on Linux, and `run` talks to the outside world only through executor, clock, guard and journal seams. It writes a schema-versioned JSON-lines journal, classes verdicts as product, harness or environment, and ships in no product binary. |

Dependency direction today (there are no cycles):

```text
glance-app -> glance-ui, glance-macos, glance-core, glance-e2e (dev)
glance-ui  -> glance-core
glance-ui-native -> glance-design, glance-core
glance-macos -> glance-core
glance-e2e -> glance-core
glance-gate -> no product crate (serde/serde_json/libc only)
```

The dependency rule and the crate split are being tightened by the renewal; this page records
what the manifests say now, not the destination. When the layering changes, update this table in
the same change as `Cargo.toml`.

## Rune pin

Glance uses the `heyimteee/rune` fork:

- repository: <https://github.com/heyimteee/rune>
- revision: `da8d46ef3a26fb425c725ff7c49c2ed28ec02193`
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

Approved ceilings live in `release.toml`; [ADR 0006](adr/0006-ceilings-policy.md) records the
approval and is amended in the same change as the manifest. The gate compiles/reads the same file,
so the product gate and the shell gate cannot drift. Do not restate a ceiling here or in the
README: link to `release.toml` or the ADR. `scripts/check-docs.sh` compares the ADR's approved
values, and any current README Settings ceiling, with `release.toml`.

## Verification

- `docs/regressions.md` is the only regression ledger. `scripts/check-docs.sh --ledger-summary`
  prints its observed-red, unproven and total counts; the ledger stores no count and only an
  `observed red` row counts as verified.
- `crates/glance-e2e/tests/notch_e2e.rs` is the parity suite. Parity scenarios: **46** in that file.
- `cargo test -p glance-core` and the pure notch suite (`cargo test -p glance-e2e --test
  notch_e2e`) run on Linux. `cargo test -p glance-gate` also runs on Linux: the planner, runner
  and journal are tested with a fake executor, virtual clock and scripted guard, and
  `cargo run -p glance-gate -- dry-run` prints the hidden Gate plan without a Mac.
  `glance-macos`, `glance-ui`, `glance-app`, the live notch targets and the live/hidden/visible
  tiers need the reference Mac.
- The release gate and its record are described in [ADR 0010](adr/0010-harness-architecture.md)
  and the release history; they are not restated here.
- Generated gate logs, captures and soak output live outside the checkout; the live root,
  retention and pre-renewal recovery are in [docs/evidence.md](evidence.md).

## Documentation sources

| Fact | Source | Checked by |
|---|---|---|
| crate list | `Cargo.toml` | `scripts/check-docs.sh` crate table and README count |
| Rune URL and revision | `Cargo.toml` | `scripts/check-docs.sh` |
| release panic strategy | `Cargo.toml` | `scripts/check-docs.sh` |
| memory and timing ceilings | `release.toml`; [ADR 0006](adr/0006-ceilings-policy.md) records the approval | `scripts/check-docs.sh` ADR/README ceiling check |
| regression entries and red evidence | [docs/regressions.md](regressions.md) | `regression_guards`; `scripts/check-docs.sh --ledger-summary` |
| generated gate evidence | [docs/evidence.md](evidence.md); `scripts/evidence_archive.py` | `tools/vsession/tests/test_evidence_archive.py` |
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
