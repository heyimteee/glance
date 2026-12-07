# glance-gate

Dev-only Gate runner. It does not ship in the product and has no product-crate dependency.

- `plan(table, request, host) -> Result<Plan, PlanError>` is pure. It selects the requested
  Test Tier, refuses a visible or real-cursor stage without a typed away approval, and orders
  stages by phase and by likelihood divided by cost.
- `run(plan, executor, clock, guard, journal) -> Report` runs the plan through four seams:
  process execution, time, safety guards and the journal. It stops at the first hard failure.
- Verdicts are `pass`, `fail(product)`, `fail(harness)` or `environment`. Environment is never a
  pass and exits `75`; product exits `1`, harness `2`, a bad plan `64`.
- The journal is JSON Lines with `schema: 2` on every record. It records each stage's resolved
  inputs, its stored-verdict key, an optional proving run and the reason a stage is not storable,
  so #161 can resume from the keys already proven in an interrupted run.

```sh
# Pure plan; works on Linux.
cargo run -p glance-gate -- dry-run
cargo run -p glance-gate -- plan --json

# Real run; macOS only because it starts the virtual session.
cargo run -p glance-gate -- run --journal target/glance-gate/run.jsonl

# Explicitly reuse stored passes, or ignore and re-prove them.
cargo run -p glance-gate -- run --stored-verdicts
cargo run -p glance-gate -- run --fresh --store /path/to/verdicts
```

The hidden Gate stage table is in `src/catalog.rs` and is checked by
`tests/script_coverage.rs`: that test runs the real `vsession-mac-gate.sh` and `vsession-soak.sh`
from a temporary root with recording stubs, then compares the recorded argv/env with the
catalog. The hidden memory stage is typed and deferred, not run: `verify-release-gate.sh` has no
memory-only entry point yet. The dry run and the journal both list the deferred stage and its
reason.

While a run is active the guard is sampled once per second. Hidden stages get a watcher-only
sample plus HID idle readings at start and end; visible stages get the full Discord, microphone,
camera, screen-lock and user-input check. A visible stage refuses a running hidden watcher; a
hidden stage refuses a missing one.

## Stored verdicts

A pass is stored under a pure key: the stage definition plus every resolved input. Path inputs
are resolved to content digests (the executable and every bundled resource, tool binaries,
scripts); the literal checkout path is replaced by the declared input name before hashing, so a
second checkout with identical bytes keys the same. The key also carries the macOS build, the
hardware model, the display profile, the Harness Protocol version, the content digest of
`release.toml`, the gate runner's own executable (its judge logic is an input), scenario
arguments and the declared environment. An input that cannot be read means no key: the stage
runs and is reported as not storable.

```text
key = BLAKE3("glance-gate.verdict/v1", canonical(stage), ordered(resolved input fingerprints))
```

`src/stored.rs` owns the key and the store. A store is one JSON file per key under
`target/glance-gate/verdicts` by default; writes go to a temporary file, are flushed, and are
renamed into place. Only a pass is recorded, with the run id, unix time, resolved inputs, tool
fingerprints, protocol version and gate version. A later failure with the same key removes the
entry. Corrupt and old-schema entries are ignored and reported (journal `stored_ignored`, the
report and the result table); they are never used.

`run(plan, executor, clock, guard, journal)` keeps today's behaviour: every stage runs and the
store is neither read nor written (it still computes the key for the journal). `run_with(...,
RunOptions { stored, policy })` adds:

| policy | lookup | record / invalidate |
|---|---|---|
| `Off` (default) | no | no |
| `On` (`--stored-verdicts`) | yes | yes |
| `Fresh` (`--fresh`) | no | yes |
| `Release` | no | yes |

Release refuses stored passes until the user approves them (#174). `--fresh` re-runs everything
and refreshes what it proves. `StoredVerdicts` is the lookup seam: `VerdictStore` implements the
cross-run store, and #161 implements the same trait from a journal's `stage_finished.key` fields.

Not storable, with the reason on the stage:

- `hidden.consistency`, `script.settings-seam`, `script.settings-clipping`,
  `script.settings-matrix`: they build their own harness app or binary from the source tree and
  run Python helpers; the full input closure is not enumerated.
- `soak.chained-10`: it sources `evidence-archive.sh` (and its Python helper) and drives
  `vsessionctl` and `vsession-scenario`.
- `probe.focus.end`: it observes the live front app and cursor, not an app artifact.
- `release-gate.hidden-memory`: it drives the whole release-gate script.

Scenario stages, including canaries, are storable. A canary that runs only a canary build does
not put the product app in its key; a negative control that runs the product app
(`shelf-hotkey` leak/off, REG-157) keeps it.

### Reproducibility (Linux, 2026-12-08)

Two clean `--release` builds of `glance-gate` from two different checkout directories, separate
targets, rustc 1.100.0, produced the same SHA-256
`3ed606dae86594b8f549bac461d88e4dc65e2d39f0d5c02284b89dff448a64e1`; a third clean build in the
first directory matched too, and the binary contains neither checkout path. This proves the
release profile (thin LTO, one codegen unit, stripped) is path-reproducible for this crate on
Linux. It does not prove the macOS `glance-app` binary or bundle is reproducible: there is no Mac
in this work, the target and linker differ, and `scripts/bundle-macos.sh` adds an icon built by
`sips`/`iconutil`, an `Info.plist`, the vendored MediaRemoteAdapter framework, a
`Contents/Resources/GlanceCommit` file with the git commit, and an ad-hoc code signature.

The key is content-addressed, so this uncertainty costs a re-run, never a wrong reuse. A rebuilt
app whose bytes differ keys differently; a commit-only change also changes `GlanceCommit`, which
is over-inclusive but safe. The limits: only declared environment values are in the key (an
inherited `VSESSION_*`/`GLANCE_*` override can still change a stage's result), and the key covers
the app bundle rather than the process's loaded image.
