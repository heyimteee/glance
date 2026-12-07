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

## Quick: one logic check, one fast build, the affected hidden checks

`glance-gate quick [--base REF]` runs `scripts/check-logic.sh`, builds the fast test app, then the
hidden scenario checks the change can affect. It prints one verdict with a time per step and a
final table naming every hidden stage that did **not** run, so a quick pass is never mistaken for
a gate pass. `--dry-run` is pure and works on Linux; a real run needs macOS.

```sh
cargo run -p glance-gate -- quick --dry-run --base main
cargo run -p glance-gate -- quick --base main --fresh   # ignore stored verdicts
```

The plan (`src/affected.rs`) is fail-safe. Facts come from
`cargo metadata --no-deps`: a crate is a product crate when `glance-app` reaches it through
normal dependencies. A small typed table maps files inside the product crates to stage groups
(notch, Settings focus/router/layout/seam, Shelf). The following select **every** hidden stage:

- an unknown path or an unknown crate under `crates/`;
- `Cargo.toml` (any), `Cargo.lock`, `release.toml`, `build.rs`, `.cargo/`, `rust-toolchain*`;
- a shared/core crate or file (`glance-core`, `glance-gate`, shared UI/macOS modules);
- `scripts/`, `tools/`, `.github/`, `assets/`, `vendor/`.

Docs select nothing (they change no app artifact). The report still names the checks that read
them (`scripts/check-docs.sh`, `scripts/check-regressions.sh`) so a docs-only quick pass is not
read as a docs check. Test-only files under a product crate and `glance-e2e` select nothing.
Tests in `tests/affected.rs` enforce that every source file under `crates/` is mapped or falls to
everything, that every hidden stage is reachable, and that known regression fix files select
their guard. `tests/replay.rs` (ignored evidence tool) replays the last sixty `main` commits:

```sh
cargo test -p glance-gate --test replay -- --ignored --nocapture
```

Quick runs the affected **typed scenario** checks only, in likelihood/cost order, up to
`QUICK_STAGE_BUDGET_MS` (12 s) and with repeats reduced to the first run. Script stages, the
soak, the focus probe, the deferred stages and an over-budget stage are named in the not-run
table. An unknown or shared change selects everything, so quick runs every runnable stage.

### The fast test build

`--quick` on `scripts/bundle-macos.sh` (wrapped by `scripts/bundle-macos-quick.sh`) builds the
`quick-app` cargo profile into `dist-quick/GlanceQuick.app`, with the bundle id
`com.heyimteee.glance.quick` and `Contents/Resources/GlanceBuildKind` set to `quick`. The default
`bundle-macos.sh` path is unchanged. `quick::release_only` types a stage from its tier, its
`HiddenMemory` group and its `AppRole::Release`/`verify-release-gate` inputs; `run_with` returns
an environment verdict for any such stage in a plan that carries a quick-marked app, before a
preflight check or stage starts. The shared scripts do not read the marker yet: the exact change
is a deferred entry in the stage table (`script.quick-build-refusal`), to be applied after v1.3.5.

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

## Controlled stage environment

A stage inherits nothing from the parent shell unless it is allowlisted or the stage declares
it. The allowlist is `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`, `LANG`/`LC_*`,
`DEVELOPER_DIR`, `CARGO_HOME`, `RUSTUP_HOME`, `CARGO_TARGET_DIR` and `CARGO_BUILD_JOBS`.
`SSH_AUTH_SOCK` is not passed: nothing in the gate uses SSH. `GLANCE_*`, `VSESSION_*`, `RUNE_*`
and `DYLD_*` reach a stage only when that stage's command declares them.

Host overrides are read by `Host` and declared by the stages that need them: a script stage
declares `VSESSION_FIXED`, a scenario stage passes `--app` and the role's override, so the
resolved app is a key input, not ambient magic. Parent `GLANCE_*`/`VSESSION_*` names a stage was
denied are listed once in the report (`dropped environment: ...`) and in the journal's
`run_finished` record.

Allowlisted values that can change a result are key inputs: `PATH` (which `python3`, `git`,
`shasum`, `xcrun` run), `HOME` (the virtual-session cache path the scripts check), `LANG`/`LC_*`
(locale-sensitive output), and `DEVELOPER_DIR`, `CARGO_HOME`, `RUSTUP_HOME`,
`CARGO_TARGET_DIR` (which toolchain and build artifacts a script uses). `USER`, `LOGNAME`,
`SHELL`, `TMPDIR` and `CARGO_BUILD_JOBS` are passed but not keyed: they change identity, a temp
location or build parallelism, not the pass/fail a stage observes.

## Stored verdicts

A pass is stored under a pure key: the stage definition plus every resolved input. Path inputs
are resolved to content digests (the executable and every bundled resource, tool binaries,
scripts); the literal checkout path is replaced by the declared input name before hashing, so a
second checkout with identical bytes keys the same. The key also carries the macOS build, the
hardware model, the display profile, the Harness Protocol version, the content digest of
`release.toml`, the gate runner's own executable (its judge logic is an input), scenario
arguments, the declared environment, the keyed allowlisted environment values, and — for the
scripts that build or drive their own tools — one over-inclusive source-tree digest plus a
toolchain report. An input that cannot be read means no key: the stage runs and is reported as
not storable.

The source-tree input is `git ls-files --cached --others --exclude-standard`: path and content
of every tracked and untracked non-ignored file, so an uncommitted edit or a new file forces a
run and an ignored build artifact does not. The toolchain input is the version report of
`rustc -Vv`, `cargo -V`, `swiftc --version`, `xcodebuild -version`,
`xcrun --sdk macosx --show-sdk-version` and `python3 --version`; a missing tool records as
absent, so its disappearance also changes the key. Both are cached once per run; on this
checkout (521 files, about 9.7 MB) the tree digest took **17.5 ms** in an unoptimised test build
(2026-12-08; 20.5 ms on an earlier run).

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

Storable now:

- All scenario stages, including canaries.
- `hidden.consistency`, `script.settings-seam`, `script.settings-clipping`,
  `script.settings-matrix` and `soak.chained-10`. Each declares the whole source tree, the
  toolchain, the fixed app, `vsessionctl` and `vpointer.dylib`; the scripts that build their own
  app or binary from the tree (`bundle-macos.sh`, `cargo test -p glance-macos`) are covered by
  the tree and toolchain inputs. Anything they read outside the tree is its own input: the fixed
  app path, the prebuilt tools, the toolchain. The scripts do not read a Canary.
- A stored soak verdict means exactly "these ten chained runs passed for these inputs". It adds
  no runs and no confidence; it is not a substitute for the nightly repeats.

Not storable, with the reason on the stage:

- `probe.focus.end`: it observes the live front app and cursor, not an app artifact.
- `release-gate.hidden-memory`: it drives the whole release-gate script and is deferred.

A canary that runs only a canary build does not put the product app in its key; a negative
control that runs the product app (`shelf-hotkey` leak/off, REG-157) keeps it.

### Reproducibility (Linux, 2026-12-08)

Two clean `--release` builds of `glance-gate` from two different checkout directories, separate
targets, rustc 1.100.0, produced the same SHA-256
`eaaeb88d878ac1b2db53987eb602af05b687d15767c774b4a46269826bdb2021`; a third clean build in the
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
