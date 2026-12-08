# glance-gate

Dev-only Gate runner. It does not ship in the product and has no product-crate dependency.

- `plan(table, request, host) -> Result<Plan, PlanError>` is pure. It selects the requested
  Test Tier, refuses a visible or real-cursor stage without a typed away approval, and orders
  stages by phase and by likelihood divided by cost.
- `run(plan, executor, clock, guard, journal) -> Report` runs the plan through four seams:
  process execution, time, safety guards and the journal. It stops at the first hard failure.
  `run_with_lanes(..., ScheduleOptions { lanes, session_slots, session_pointers })` is the same
  runner with 1 to 4 lanes; `run` is the one-lane default and behaves exactly as before.
- Verdicts are `pass`, `fail(product)`, `fail(harness)` or `environment`. Environment is never a
  pass and exits `75`; product exits `1`, harness `2`, a bad plan `64`.
- The journal is JSON Lines with `schema: 5` on every record. It records each stage's resolved
  inputs, its stored-verdict key, an optional proving run, evidence digests and the reason a stage
  is not storable, so #161 can resume from the keys already proven in an interrupted run.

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

Every document or line the runner parses is listed with its producer in
[PARSERS.md](PARSERS.md): a fixture comes from the real producer, or it copies the producer's
format string and names the source line.

## Quick: one logic check, one fast build, every affected hidden check

`glance-gate quick [--base REF]` runs `scripts/check-logic.sh`, runs `scripts/check-docs.sh` and
`scripts/check-regressions.sh` when they read a changed file, builds the fast test app, then
**every** affected hidden check, scripts and repeats included, in likelihood/cost order. It stops
at the first hard failure and prints each step and each hidden stage as it finishes. The final
table names every stage that did **not** run, so a quick pass is never mistaken for a gate pass.
`--dry-run` is pure and works on Linux; a real run needs macOS.

```sh
cargo run -p glance-gate -- quick --dry-run --base main
cargo run -p glance-gate -- quick --base main --fresh   # ignore stored verdicts
cargo run -p glance-gate -- quick --base main --first   # short: 6 s budget, never a pass
```

Only release-only stages (visible/real tiers, the hidden memory group, the release app and the
release-gate tool), deferred stages and the ten-run soak stay out; each is named with its reason.
`--first` runs what fits `QUICK_STAGE_BUDGET_MS` (6 s) and reports a separate outcome:
`FIRST CHECKS OK: 1 of 8 affected checks run, 7 not run`, exit `3`. It is never called a pass
unless every affected check ran. JSON carries `"outcome": "first_checks_ok"`, the run/affected/
not-run counts and exit `3`.

A change that only names test or example sources no quick step and no hidden stage runs is
`NOTHING CHECKED` with exit `4` (JSON `"outcome": "nothing_checked"` and the paths). It is not a
pass: nothing observed the change. A mapped live test (for example
`crates/glance-macos/tests/settings_interaction_live.rs` → `script.settings-matrix`) runs that
stage instead.

The plan (`src/affected.rs`) is fail-safe. Facts come from
`cargo metadata --no-deps`: a crate is a product crate when `glance-app` reaches it through
normal dependencies. Two typed areas divide the product source:

- **Settings**: `crates/glance-macos/src/settings_window.rs` and everything under
  `src/settings_window/`; selects every stage that opens or inspects Settings (hidden-flow,
  REG-027, REG-076, activation, REG-T155, close focus, menu, size, scroll, seam, clipping,
  matrix, preflight).
- **Notch**: `crates/glance-ui/src/{notch_shell,shelf,hotkey}.rs` and
  `crates/glance-macos/src/{hover,shelf,pasteboard,drop,airdrop,quicklook,trash}.rs`; selects
  hidden-flow, REG-157 cold/negative, hidden.consistency, every product-app shelf-hotkey stage,
  preflight, activation and menu.

Everything else is fail-safe and selects **every** hidden stage: `main.rs`, `live_e2e.rs`,
`window.rs`, `display.rs`, `focus.rs` and every other file. A stage with no known area belongs to
both areas, so a new scenario is never skipped silently; canary-only tool tests stay with
Everything. The following also select **every** hidden stage:

- an unknown path or an unknown crate under `crates/`;
- `Cargo.toml` (any), `Cargo.lock`, `release.toml`, `build.rs`, `.cargo/`, `rust-toolchain*`;
- a shared/core crate or file (`glance-core`, `glance-gate`, shared UI/macOS modules);
- `scripts/`, `tools/`, `.github/`, `assets/`, `vendor/`.

Docs select no hidden stage; quick runs the docs/regressions checks as steps instead of naming
them as not run. A test or example source that a hidden stage builds is mapped to that stage
(`crates/glance-macos/tests/settings_interaction_live.rs` → `script.settings-matrix`), derived
from the script text by `tests/affected.rs`. Test sources that `scripts/check-logic.sh` or
`check-regressions.sh` runs are named as covered; every other macOS/test-only source is named as
not run, so a green quick is never read as their pass.

`tests/affected.rs` enforces that every source file under `crates/` is mapped, falls to
everything, or is a test/doc file with a reason; that every hidden stage is reachable; and that
known regression fix files select their guard; the ledger-derived test currently covers 21 rows
whose guard names a hidden stage and whose row names a parseable source file. `tests/replay.rs`
(ignored evidence tool) replays
the last sixty `main` commits:

```sh
cargo test -p glance-gate --test replay -- --ignored --nocapture
```

### The fast test build

`scripts/bundle-macos-quick.sh` is a standalone script for the quick test app: the `quick-app`
cargo profile, `dist-quick/GlanceQuick.app`, bundle id `com.heyimteee.glance.dev.quick` and
`Contents/Resources/GlanceBuildKind=quick`. It does not touch `scripts/bundle-macos.sh`; that
release path is byte-identical to `gates/integration`, so its default, `--harness` and
`--production` behaviour is unchanged. `quick::release_only` types a stage from its tier, its
`HiddenMemory` group and its `AppRole::Release`/`verify-release-gate` inputs; `run_with` returns
an environment verdict for any such stage in a plan that carries a quick-marked app, before a
preflight check or stage starts. The shared scripts do not read the marker yet: the exact change
is a deferred entry in the stage table (`script.quick-build-refusal`), to be applied after v1.3.5.

### The 9 to 14 s target

The default now runs the whole affected set, so a Settings edit is not a 9 to 14 s command yet.
From the catalog costs, the six edited areas are:

| edit | affected | serial | sum/4 | 4-lane lower bound | longest stage |
|---|---:|---:|---:|---:|---:|
| `settings_window.rs` | 16 | 267 s | 66.8 s | 120 s | 120 s (`script.settings-matrix`) |
| `settings_window/geometry.rs` | 16 | 267 s | 66.8 s | 120 s | 120 s |
| `settings_window/views.rs` | 16 | 267 s | 66.8 s | 120 s | 120 s |
| `notch_shell.rs` | 19 | 104 s | 26.0 s | 26 s | 20 s (`hidden.consistency`) |
| `window.rs` (now everything) | 36 | 381 s | 95.2 s | 120 s | 120 s |
| `hover.rs` | 19 | 104 s | 26.0 s | 26 s | 20 s |

The 4-lane lower bound is `max(longest stage, total/4)`: a single long stage cannot be split.
The target therefore depends on #166 (parallel lanes) **and** #167 (shorter scenarios/scripts):
every Settings edit is capped by the 120 s matrix, the notch edits by the 20 s consistency
script, and `window.rs` now selects everything. `--first` is the current short path, not a
pass.

### Measured on Linux (2026-12-08)

| What | Result |
|---|---|
| `quick --dry-run` (git + cargo metadata + map), 12 runs | 53.1 to 56.6 ms, median 53.9 ms |
| `cargo metadata --no-deps --offline` alone | median 39.9 ms |
| the pure map, 1000 selections | 96.0 µs each |
| one-line edit, `cargo build --profile quick-app`, cross `aarch64-apple-darwin` | UI 0.47 s, app 0.91 s, macOS 0.79 s (median) |
| the same with `dev` | UI 0.47 s, app 0.92 s, macOS 0.80 s |
| the same with `release` | UI 2.67 s, app 89.0 s, macOS 9.72 s |

The app rows stop at the Mac-only final link, which fails on Linux; only the compile is timed.
`quick-app` matches `dev` on a Linux incremental compile and is far below `release`. The Mac
link/sign and the affected hidden session are not measured here: they need the Mac that this
ticket is not allowed to use. `check-logic.sh` is 2.3 to 2.5 s warm on this checkout.

The hidden Gate stage table is in `src/catalog.rs` and is checked by
`tests/script_coverage.rs`: that test runs the real `vsession-mac-gate.sh` and `vsession-soak.sh`
from a temporary root with recording stubs, then compares the recorded argv/env with the
catalog. The hidden memory and hidden Settings stages are hidden stages of the run before the user
leaves. The memory stage uses `verify-release-gate.sh --functional --hidden --memory-only`,
which runs exactly the hidden memory stages and skips the mac-gate and the ten-run soak; it
prints that the hidden tier was not run.

While a run is active the guard is sampled twice a second. Hidden stages get a watcher-only
sample and a full Discord/device sample at start and end; visible stages get `ps` and one
`pmset` reading plus the listen-only user-input file. The pre-start sample also refuses a locked
screen and a playing video. A visible stage refuses a running hidden watcher; a hidden stage
refuses a missing one. HIDIdleTime is not read during a run.

## Away mode

`plan --mode away` is pure and works on Linux. It needs a typed approval that carries the user's
own words and the time they said them:

```sh
cargo run -p glance-gate -- dry-run --mode away \
    --away-words "I am away for coffee" --away-at-ms 1766000000000
```

The away table is in `src/away.rs`; every stage calls an existing script or tool unchanged. The
order is prescribed by FAST-135, not likelihood-first:

1. one 30 s quiet window (the floor is 30 s; FAST-135 change 4)
2. the visible Settings gate (`--quiet-done`, `$GLANCE_GATE_APP_PID`) and its typed verdict:
   `GATE done` must be present and every `GATE fail=` other than `fail=target5 pane=` and
   `fail=target7 cycle=` (the two known from v1.3.4) stops the run after that stage
3. the compiled window-order stage (`settings-level-order.swift`), the real-cursor gate with ten
   rounds (`--runs 10 --report-out`), the visible oracle, the peer tie and the visible half of
   the fidelity comparison
4. the prepared hidden chain copied into the evidence directory, the comparison/evidence script
   (`vsession-calibration-evidence.py`), the front-app checks and the schema-6 calibration record
5. `verify-release-gate.sh --final --visible-only`, which proves the hidden tier with
   `glance-gate proved` and runs the visible memory stages

The old-build REG-154 rounds and the duplicate hidden Settings gate are gone from the away plan;
both live in the hidden run before the user leaves. The old removal switches and their deferred
entries are deleted.

### Preparation, not waiting

`glance-gate prepare --for away` does every hidden step while the user still works: it compiles
the Swift tools (`real_input_gate.swift`, `settings-level-order.swift` and the hidden-watch quit
helper), checks or builds the app bundles and the peer, runs the hidden gate with its ten-run
soak (stored verdicts on, fresh) and proves it, runs the hidden chain and the hidden fidelity
half, and runs the rehearsal. It writes `prepared-away.json` with the plan key and a digest of
every compiled tool and hidden half. The away run refuses a missing, changed or stale manifest
before it inspects the user's Glance.

`glance-gate proved --app APP` starts nothing. It prints each hidden stage with the run and time
that proved it and exits 0 only if every hidden stage, including the ten-run soak, has a pass
from one complete fresh run with exactly the current inputs, and no later run failed any of
those stages with the same inputs. `probe.focus.end` is not storable: it must have passed in the
proving run's journal. A later failure with the same key cancels the proof.

### Guards and the user's Glance

Before the run: any Discord process (the bundle path or a command name ending in
`Discord`/`discord`), the microphone, the camera, a playing video (another process's display
sleep assertion, not caffeinate) or a locked screen refuses with the app intact. During the run
the guard samples twice a second with the same two commands the morning script uses (`ps` and
one `pmset`); Discord, the microphone or the camera stops the process group and the run within
about a second. HIDIdleTime is not used: our own synthetic events reset it. Real input is the
listen-only detector's untagged-event log, and a safety failure is blamed on the user only when
the scenario tool's own `attribution` is `user`; otherwise it is a harness failure.

The display is kept awake by `caffeinate -di -w <our pid>`. The hidden watcher is stopped with
its `STOP` file and started again on every exit path, including a guard stop and a signal.

A production Glance running from `/Applications` is refused unless the approval used
`--allow-quit-user-glance`; then it is quit through the compiled `NSRunningApplication` helper
with the exact pid (no Apple event, no signal, no pattern, no fallback), the exact pid is waited
for, and the same app bundle is reopened in the background on every exit path. The helper path
comes from the preparation manifest. A Glance that was not running is never opened, and a dev
build is left untouched.

### Resume and warnings

A release away run is one uninterrupted run. `--resume` is diagnosis only: it uses the earlier
journal for the stages it can keep, removes the certification tail (the evidence, record and
`--final --visible-only` stages) and labels the result `diagnostic resume; not a certification`.

A Warn never ends in a certified pass. A peer-tie or comparison warning is listed in the final
block and the record and final verdict are skipped. The final block names the verdict, the
Settings memory numbers against `release.toml`, the real-cursor run count, every warning, what
was not run and how long the user was away.

### Detached start

A dead SSH session must not kill or orphan the run. Start it detached:

```sh
nohup <this binary> run --mode away --away-words WORDS --away-at-ms EPOCH_MS \
    --allow-quit-user-glance >> target/glance-gate/away.stdout 2>&1 &
```

`--detach` does the same from the runner and returns at once. Follow the run in the away
directory's `progress.log`, `target/glance-gate/<run>.jsonl` or the final block.

## Parallel lanes

`--lanes N` (1 to 4; default 1) starts stages side by side only when every resource they declare
is free. The scheduler is pure (`src/schedule.rs`), so the dry run and a real run make the same
decisions:

```sh
cargo run -p glance-gate -- dry-run --lanes 4 --session-slots 4
```

A stage declares what it needs alone in `Stage::resources`:

| Resource | Declared by | Why it cannot overlap |
|---|---|---|
| session slot | every `starts_session` stage | one virtual-session app per slot |
| every session slot | `single_session` (`hidden.consistency`, `soak.chained-10`, `settings-seam`, `settings-clipping`) | the script reads the tools' shared `current` pointer and stops by name |
| pasteboard | the nine `shelf-hotkey` stages | the named `vsession` pasteboard is system-wide |
| hotkeys | the same nine | conservative: hidden delivery is per process, the real Carbon tier is not |
| cargo build | `settings-seam`, `settings-clipping`, `settings-matrix` | one shared `CARGO_TARGET_DIR` |
| dist output | `settings-seam`, `settings-clipping` | one shared `dist/` |
| focus | `probe.focus.end` | it observes the real front app and cursor |
| peer app | the hidden memory stage | one repo peer |
| whole host | visible, real-cursor and real-display tiers, away stages, the memory groups | by type |

The session slot is a pool, not a special case. The default pool is one slot (today's tools take
one `lock` and publish one `current` file), so two session stages never overlap and more lanes
gain nothing for them. `--session-slots N` says the tools support N slots; `--session-pointers`
says the scripts take a session run directory instead of the shared pointer. Both default off.
The exact changes those two switches wait for are in [ADR 0013](../../docs/adr/0013-parallel-hidden-lanes.md).

Lane 0 always takes the earliest stage in plan order, so the likeliest failure starts first.
Spare lanes take the longest remaining chain of stages that cannot overlap, which is what
shortens the total. Phases are barriers: Prepare finishes before Normal, and the epilogue probe
runs last. The same plan, options and costs give the same start times and lane assignments.

The first hard failure stops new starts; the stages still running are stopped and recorded as
`not_finished`, which is neither a pass nor a failure and is never stored. One guard sampler
covers every lane (one `HiddenWatch` per half second; a full `HiddenStart` every fifth tick when
lanes > 1, so a call starting mid-run gives new stages the background priority; the lane count
is not reduced). If a guard
stop or an interrupt hits more than one running stage, the run is classed as environment and
every running stage is named. A cursor/front safety failure while stages overlapped is classed
as harness, names every stage that ran concurrently and says to repeat the gate serially; there
is no automatic retry and no stored verdict.

### Estimates (ms, from the catalog costs)

`cargo test -p glance-gate --test lanes -- --nocapture the_reported` prints and asserts this
table. "Slots" is the tools' pool; "pointers" also applies the script change. The one-lane column
is today. The hidden plan now includes the hidden Settings and hidden memory stages before the
user leaves; that is why the hidden gate's serial cost grew.

| gate | stages | serial | 1 | 2 | 4 | 1 + slots | 2 + slots | 4 + slots | 1 + slots + pointers | 2 + pointers | 4 + pointers | limit |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| hidden gate | 40 | 1625100 | 1625100 | 1625000 | 1625000 | 1550000 | 1509000 | 1069000 | 1625100 | 1265000 | 1069000 | the 288 s soak |
| hidden gate without soak | 39 | 1337100 | 1337100 | 1337000 | 1337000 | 1262000 | 1221000 | 991000 | 1337100 | 1111000 | 991000 | cargo build: 210 s |
| quick Settings edit | 16 | 267000 | 267000 | 267000 | 267000 | 237000 | 224000 | 211000 | 267000 | 211000 | 211000 | cargo build: 210 s |
| quick Notch edit | 19 | 104000 | 104000 | 104000 | 104000 | 66000 | 66000 | 66000 | 104000 | 66000 | 66000 | pasteboard: 45 s |

With one slot every lane count is the serial cost: the tools still take one session at a time.
With slots but today's scripts, the four
`single_session` stages hold every slot and cap the gain. With the scripts changed, the hidden
gate without the soak is capped by the three build stages sharing one target (210 s); a Notch
edit by the nine pasteboard stages (45 s). The estimates are catalog costs, not measurements on
the Mac; #167 shortens the stages themselves.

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

### Controlled stage environment


Every stage starts from the controlled environment in `src/environment.rs`: only the allowlisted
parent keys (`PATH`, `HOME`, locale, toolchain) plus the stage's own declared `GLANCE_*` and
`VSESSION_*` values reach the script. The away table declares the bundle's exports and each
stage's extra variables. The coverage test computes the effective environment with
`environment::stage_environment` and compares it with what the real script saw, so it cannot pass
by inheriting an undeclared value.

### Resume

`--resume <run-id>` reads `target/glance-gate/<run-id>.jsonl`; nothing else turns resume on.
It uses the interrupted run's shared output directory (recorded in `RunStarted`), requires a new
valid approval and a new quiet window, and answers lookups through the same `StoredVerdicts`
trait as the cross-run store — but only from that one journal. A pass counts only when the old
line was a fresh pass (`keepable`, set for any pass this run proved with a key and readable
evidence, whatever the store policy; `recorded` only says the cross-run store has it), was not
itself kept, has a stage key, and its evidence files still have the recorded digest. Warn, skipped, failed and environment results never count. A
truncated line is reported and ignored. Live-state stages (quiet, focus, focusprobe, front and
current checks) are marked unstorable and always run, so the start and end focus samples come
from the same attempt. The report prints each kept stage with the run that proved it. The
calibration JSON cannot name an earlier attempt yet; the typed report and journal do, and the
deferred `away.resume-provenance` item names the `vsession-calibration.py` change.

## Rehearsal

`glance-gate rehearse --for away|release` walks the whole path with a fake executor before the
Mac is used. It checks every script and tool, the variables each script reads under `set -u`,
every output a later Stage or check reads, shell syntax (including the bash 3.2 empty-array
hazard), versions (`Cargo.toml`, `Cargo.lock`, the bundle/DMG labels, the Settings label, the
release-gate banners, the changelog, the Info.plist template and the tag), the calibration
record's app commit, approvals, the session lock and another Gate's pid, free disk, the tool
binaries against their sources and the fixed, old, release and canary apps the plan uses.

Every problem is printed with its fix in one run. A printed label blocks a release but is only a
note for an away run; a stale package lock, the wrong app plist or commit, or a stale calibration
commit blocks both, as does a quick-marked fixed, old or release app. A fact Linux cannot read is
printed as "not checked here". A clean rehearsal writes `target/glance-gate/rehearsal-<scope>.json`, keyed
on the source tree, scripts, tools, app bundles, settings, lane settings and plan with the
`#160` digests. The
away command refuses to start without a token for identical inputs and `host_verified = true`;
release mode (#174) uses the same `require_start` function with `Scope::Release`. Locks, disk and
the approval are read again at the start. See `docs/gates-rehearsal.md` for the recorded mistakes
this replays and the limits.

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

A night pauses before a stage while Discord, the microphone, the camera or the user is active.
`HIDIdleTime` is not used: our own synthetic events reset it, so the listen-only detector's
untagged events are the only user source. While paused it re-checks every 5 s. `--user-idle-seconds`
is still accepted for compatibility but has no effect. During a stage it takes the full call/HID sample on the first and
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
- The runner no longer uses `HIDIdleTime` for stage classification, lane reduction or the
  nightly recent-use stop: the hidden run's own synthetic events reset it. The scenario tool's
  `attribution`/`real_events` fields are the source for a user-caused safety change.
- The evidence archive path, `df` on the evidence volume, `pmset -g batt`, the clipping seed
  through the real tool, and the hidden watcher files are fixture-tested only here.

There is no scheduler and no LaunchAgent: only this command. Exit codes follow the Gate:
`0` all observed stage runs passed, `1` a product failure, `2` a harness failure, `75` the
environment stopped or bounded the night (including a night with no observed runs), `64` a bad
request.
