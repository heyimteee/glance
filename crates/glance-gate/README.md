# glance-gate

Dev-only Gate runner. It does not ship in the product and has no product-crate dependency.

- `plan(table, request, host) -> Result<Plan, PlanError>` is pure. It selects the requested
  Test Tier, refuses a visible or real-cursor stage without a typed away approval, and orders
  stages by phase and by likelihood divided by cost.
- `run(plan, executor, clock, guard, journal) -> Report` runs the plan through four seams:
  process execution, time, safety guards and the journal. It stops at the first hard failure.
- Verdicts are `pass`, `fail(product)`, `fail(harness)` or `environment`. Environment is never a
  pass and exits `75`; product exits `1`, harness `2`, a bad plan `64`.
- The journal is JSON Lines with `schema: 1` on every record. It records the resolved inputs for
  each finished stage, so #160 can key stored verdicts and #161 can resume.

```sh
# Pure plan; works on Linux.
cargo run -p glance-gate -- dry-run
cargo run -p glance-gate -- plan --json

# Real run; macOS only because it starts the virtual session.
cargo run -p glance-gate -- run --journal target/glance-gate/run.jsonl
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

## Away mode

`plan --mode away` is pure and works on Linux. It needs a typed approval that carries the user's
own words and the time they said them:

```sh
cargo run -p glance-gate -- dry-run --mode away \
    --away-words "I am away for coffee" --away-at-ms 1766000000000
```

The away table is in `src/away.rs`; every stage calls an existing script or tool unchanged. The
order is prescribed, not likelihood-first:

1. one quiet window (default 600 s; the approved floor is 180 s)
2. the visible Settings gate, so the likeliest failure is reported first
3. the front-app baseline, the visible routing oracle, the peer tie, fidelity, the hidden chain
4. the real-cursor gate and the old-build REG-154 rounds
5. the hidden Settings gate and the visible-vs-hidden comparison
6. the front-app and real-cursor document checks, then the one-time calibration record

The bundle's inline checks (cursor restored, user windows unchanged, front app restored, the five
step-comparison rows, hidden memory deferred to visible) are typed artifact checks in
`src/checks.rs`. They read only the documents the real tools wrote; the gates and
`vsession-calibration.py write` are called unchanged and are never reimplemented.

`tests/away_coverage.rs` runs the real `scripts/vsession-away-bundle.sh` from a temporary root
with recording stubs and compares every recorded invocation and its environment with the away
plan. The bundle's own `vsessionctl stop` and second detector are asserted separately; the
detector is a typed deferred item because the executor has no background-process seam yet.

### Switches

Every switch defaults to today's behaviour and the dry run and report always name a switched-off
check:

- `--remove-old-build-reg154` (default off)
- `--remove-hidden-settings-gate` (default off)
- `--real-cursor-rounds N` (default 10; the spec's proposal is 3)
- `--quiet-seconds N` (default 600; the approved floor is 180)

Removing either stage needs a matching change in `scripts/vsession-calibration.py` because the
record writer requires that evidence; the deferred list names both changes.

### The user's Glance

Before any stage the runner inspects the user's Glance. A production app running from
`/Applications` is refused unless the approval used `--allow-quit-user-glance`; then it is asked
to quit politely (an Apple event, never a kill), the exact pid is waited for, and the same app
bundle is reopened in the background on every exit path, including a guard stop and a signal. A
Glance that was not running is never opened, and a dev build is left untouched.

### Deferred items

The away plan lists every step that still needs a shared-file change, with the exact change:
`gate-settings.sh`'s own 180 s quiet wait, the missing visible-memory entry point in
`verify-release-gate.sh`, the REG-154 identity block, and the calibration-writer changes needed
by the two removal switches. A dry run prints them after the switches. The guard's detector stays
alive between stages and keeps its file offset, so the final visible sample sees input from a
gap (including between the record stage and the report); the bundle's separate watch file is not
a deferred item.

### Before the first real away run on the Mac

Run the quit Apple event once by hand from the same terminal or agent context that will run the
gate, and approve the macOS Automation prompt. Otherwise the consent dialog can appear on the
user's screen during the away window.

SIGKILL and power loss cannot be handled: if the runner dies at the moment the user's Glance is
quit, the app stays quit. There is deliberately no helper for that case.
