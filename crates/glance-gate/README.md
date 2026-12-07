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

## Nightly repeats

`glance-gate nightly` runs seeded repeats of the hidden stages so a rare flake is found without
spending the user's time. It runs only hidden stages (a `NightlyStage` refuses any other tier or
away requirement by type), in one serial lane, always at background priority, and it never reads
or records a stored verdict. The ten-run soak is not part of a night: `StageGroup::Soak` is
excluded and stays in the Gate.

```sh
cargo run -p glance-gate -- nightly --dry-run --seed 42   # Linux: the seeded plan
cargo run -p glance-gate -- nightly --seed 42 --minutes 480
cargo run -p glance-gate -- nightly --replay 12345678901234567890
```

A real night needs macOS because every stage starts the virtual session; `--dry-run` is the
Linux-side plan and does not start anything.

Each round derives a seed from the night seed, records it and the exact stage order in the
nightly journal, and shuffles the stages with it inside each phase. The phase order stays the
Gate's: prepare stages first and the focus probe last. `--replay SEED` runs exactly one round with
that recorded seed, including its stage order and tool seeds. Today only
`script.settings-clipping` takes a seed (`VSESSION_REPRO_SEED`); the round seed replaces its
fixed default and the matching constant input. Every other tool has no seed argument, so for
those stages the seed covers the order only. The dry run says which stages are seeded.

One night is one build. The first resolved `app.*` and `tool.*` fingerprint of each key is the
night's baseline; if a key later changes, that stage's result is discarded (its failure evidence
is not written) and the night stops with the changed key. The journal records the full values and
the report prints the build fingerprint the counted results belong to.

A night pauses before a stage while Discord, the microphone, the camera or the user is active:
`HIDIdleTime` below `--user-idle-seconds` (default 120) counts as the Mac being in use. While
paused it re-checks every 5 s. During a stage it takes the full call/HID sample on the first and
every fifth watch tick and the cheap hidden-watcher sample in between, so a long stage does not
spawn `pgrep`/`pmset`/`ioreg` every second. If one of those starts during a stage, the stage is
stopped within about five seconds and recorded as `environment`, not as a failure and not as a
run; the night continues after the pause. Nothing is left running. A hidden
watcher violation ends the whole night at once; a missing watcher also ends it, because no hidden
stage can run safely.

Limits are checked between rounds and before each stage: `--minutes` (end time),
`--rounds` (maximum rounds), `--min-free-gib` (free disk on the evidence volume) and the battery
(below 20 % while not on AC). A stage is not started unless its own timeout (or a larger known cost)
fits before the end time, so a night due to end at 06:00 does not start a fifteen-minute stage
at 05:59. Thermal
state is not read: `pmset -g therm` only reports a scheduler limit after a warning was recorded,
which is not a current reading. A failed disk read stops the night rather than pretending the
disk is free. SIGINT/SIGTERM/SIGHUP stop the current stage, run the same process-group cleanup as
the Gate, write a partial report and leave the journal flushable.

A product or harness failure does not end the night. Its stage, round seed, class, failed checks,
exit and bounded output go to the evidence folder and the nightly journal, and the remaining
stages still run. Three identical failures (same stage, class and failed-check set) stop the
night; nothing is retried to turn it green, and every result counts once. Environment attempts
are excluded from the run count and the rate.

The report prints runs, passes, failures by class, every round seed and, per stage and overall,
the one-sided 95 % exact binomial upper bound (`BetaInv(0.95; failures + 1, runs - failures)`),
not the rule of three. Evidence is created through `scripts/evidence_archive.py new-run --tier
nightly --label nightly`. `nightly` is a separate archive tier, so four nights cannot prune the
hidden gate's newest three runs. Failure files are capped at 64 KiB each and 32 MiB per night by
default.

The executor owns each stage's output file. Nightly deletes it after judging the stage; the
failure's captured output is copied into the bounded evidence file first. Outside nightly, a
failed stage's output file is kept and its path is printed in the result table, while a passed
stage's file is removed; any file still unretired when the executor drops is removed too.

The leak slope is a pure function, `nightly::leak_slope((cycle, MB) …, warmup)`, with a Student's
t confidence interval after the warm-up samples. It is not fed yet: the only existing hidden
tool that prints memory over repeated open and close cycles is the fast churn of
`scripts/verify-release-gate.sh --functional --hidden`, whose `GATE_CHURN_FAST_MALLOC cycle=…`
lines come from ten reveal + Settings open/close cycles. That script has no memory-only entry
point and is in the no-edit list until v1.3.5 is out, so `nightly.leak-slope` is a typed
deferred entry in the plan and report. It names the exact change: a `--churn-only [--cycles N]`
entry point, plus a configurable cycle count in the app's fast-churn loop for more than ten.
A hidden memory measurement never certifies a ceiling (ADR 0006); a slope is trend evidence.

### Mac checks (not run on Linux)

- A real night starts the virtual session, so it needs macOS. The Linux work covers the plan,
  pause and stop decisions with a fake guard, executor and virtual clock; it does not prove the
  real Discord, microphone, camera or HID readings.
- `gate-settings.sh` records that the harness's own synthetic events can reset `HIDIdleTime` on
  visible runs; hidden behaviour is not known. If five stages in a row are stopped for recent use
  even though each stage started with an idle time above the limit, the night stops with
  `our own events may reset the idle clock; check on the Mac` instead of looping. This must be
  checked on the Mac.
- The evidence archive path, `df` on the evidence volume, `pmset -g batt`, the clipping seed
  through the real tool, and the hidden watcher files are fixture-tested only here.

There is no scheduler and no LaunchAgent: only this command. Exit codes follow the Gate:
`0` all observed stage runs passed, `1` a product failure, `2` a harness failure, `75` the
environment stopped or bounded the night (including a night with no observed runs), `64` a bad
request.
