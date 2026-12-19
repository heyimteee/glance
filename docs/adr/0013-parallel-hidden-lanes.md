# ADR 0013 — Parallel hidden lanes: typed resources, session slots and one guard sampler

- Status: Proposed. The runner side (#166) is built and off by default; the tool-side session slots are a planned follow-up
- Date: 2026-12-08
- Ticket: #166 (spec #157)
- Related: [ADR 0003](0003-focus-safety.md), [ADR 0005](0005-virtual-input-session.md),
  [ADR 0010](0010-harness-architecture.md); `crates/glance-gate/README.md` § Parallel lanes

## Context

The hidden Gate runs 37 stages one after another, and most of the wall time is waiting inside a
session, not testing. #166 asked for independent hidden sessions side by side in their own slots,
with anything that shares the pasteboard, hotkeys or focus kept serial.

Today the tools allow exactly one session (`tools/vsession/ctl/Sources/VSSession.swift:83-93`,
`VSCore.swift:29-36`). A second `start` refuses because the `lock/` directory exists. `current`
is one file (`VSCore.swift:36,77-78`) that every unqualified `vsessionctl` command and several
scripts read, so "the session" is process-global even though each run directory is private
(`VSSession.swift:95-104`). The runner also had one serial stage loop with no way to express
"these two stages may overlap".

## Decision

1. **Lanes are a schedule, not a thread pool.** `crates/glance-gate/src/schedule.rs` is pure and
   shared by the dry run and the runner. `--lanes N` is 1 to 4 and defaults to 1. One event loop
   polls several children. The same plan, lane count, slot count and costs always give the same
   start times, lane assignments and resource holdings.
2. **A stage declares what it needs alone.** `Stage::resources` is typed: `pasteboard`,
   `hotkeys`, `focus`, `dist_output`, `cargo_build`, `single_session`, `peer`. The session slot
   comes from `starts_session` and the host's pool, so the single slot is a pool of one, not a
   special case: two session stages cannot both hold it. A stage with an empty need set may run
   beside any stage that does not share a fixed resource.
3. **The session slot is a pool.** `ScheduleOptions::session_slots` defaults to 1 (today's tools).
   With a pool of one, every session stage is serial whatever the lane count. A stage that reads
   the shared `current` pointer or stops by name declares `single_session`; until
   `ScheduleOptions::session_pointers` is set (the scripts take a run directory) it holds every
   slot. `--session-slots` and `--session-pointers` are opt-in and default off.
4. **Order.** Lane 0 takes the earliest fitting stage in plan order, so the likeliest failure
   starts first. Spare lanes take the longest remaining chain of stages that cannot overlap,
   which is what shortens the total. Phases are barriers (Prepare, Normal, Epilogue, Evidence).
5. **First failure.** A hard failure stops new starts. Stages still running are stopped and
   recorded as `not_finished`: never a pass, never a failure, never stored, never resumed. A
   stage that had already exited in the same tick is judged on its own result; only the still
   running ones are ended by the sibling.
6. **One guard sampler.** The loop samples the guard once per second for every lane; hidden lanes
   get a cheap `HiddenWatch`, and with lanes > 1 a full `HiddenStart` every fifth tick so a call
   or real input starting mid-run is seen. A call limits new starts to one background lane; a
   lower `HIDIdleTime` (real input) limits new starts to one lane for the rest of the run.
   Running stages are not stopped for a call (today's hidden rule). A guard stop or interrupt with more than one
   running stage is classed as environment and names every stage. A cursor/front safety failure
   while stages overlapped is classed as harness, names every stage that ran concurrently and
   says to repeat the gate serially. There is no automatic retry and no stored verdict.
7. **Solo by type.** Visible, real-cursor and real-display-perf tiers, every away stage and the
   memory groups hold the whole host. There is no id-based exception.

## What two hidden sessions share today

| Shared thing | Fact and where | Effect on two sessions | Decision |
|---|---|---|---|
| `current` session file | `~/Library/Caches/glance-vsession/current`, written by `saveSession` (`VSCore.swift:36,77-78`), read by `loadSession` (`VSCore.swift:52-70`) and by `scripts/vsession-hidden-consistency.sh:51`, `scripts/vsession-soak.sh:21,69`, `scripts/vsession-settings-page-build.sh` (stop), `scripts/vsession-compact-time-hidden.sh:83`, `scripts/vsession-fidelity.py:42,79`, `scripts/vsession-peer-tie.py:48`, `scripts/vsession-visible-oracle.py:48,136`; `stopSession` removes it only if it points at this run (`VSSession.swift:250-253`) | last start wins; an unqualified `stop` stops the wrong run; `loadSession` refuses with "multiple active sessions" (`VSCore.swift:59-61`) | **shared**; `single_session` stages hold every slot; per-slot pointers in the plan below |
| cache directory and lock | `~/Library/Caches/glance-vsession` (`VSCore.swift:29-34`); `lock/` claimed by `mkdir` and owned by `lock/id` (`VSSession.swift:83-93`, removed `:255-259`) | the second `start` refuses; one session at a time | **shared exclusive**; the per-slot lock is the main tool change |
| run directory | `runs/<ISO stamp>-<id>` with `home/`, `data/`, `qa/`, `vp.jsonl`, `vp.cmd`, `session.json`, a fresh `vpointer.dylib` (`VSSession.swift:95-104,123-129`) | already private per session; a same-id start in the same second could collide | private; include the slot in the path |
| app data directory | temp `HOME`, `GLANCE_DATA_DIR`, `GLANCE_SETTINGS_QA_DIR` per run (`VSSession.swift:136-144`); `DataRoot` refuses production and an unbundled build (`crates/glance-core/src/data_root.rs:1-30`) | isolated | **no change** |
| bundle id and LaunchServices | the same dev bundle id is required (`VSSession.swift:13-16,70-72`); apps are launched by executable path (`VSSession.swift:174-184`), never through `open`/LSOpen; no single-instance check in the app | several instances of one bundle are legal; a lookup by bundle id (`crates/glance-macos/src/focus.rs:28-41`, `media.rs:205`) could pick either, but hidden stages do not use those lookups | not a hidden conflict; real/visible stay serial |
| window level band | `base + rank` in the 32-level hidden band (`dylib/src/vp_route.c:110-120`, `dylib/src/vp_hidden.m:132-149`), base `CGWindowLevelForKey(kCGMinimumWindowLevelKey)` | both apps use the same band and often the same point; z-order is arbitrary but hidden windows are below the wallpaper | read-only; plan gives each slot a sub-band |
| window lookup by owner or bundle | per-pid state (`ctl/Sources/VSObserve.swift:27,105`); the driver's `SLSFindWindowAndOwner` by point (`VSDriver.swift:77-97`) is bypassed in hidden mode (`VSDriver.swift:164-176`); the preflight leak check is **own-pid only** (`dylib/src/vp_preflight.m:74-105`, `scenario/Sources/Scenarios.swift:248-278`) | a sibling's hidden window at the point can mask a real leak (false pass) | **unknown → serial for the proof** until the owner/level check is fixed; functional stages can overlap |
| virtual pointer | cursor and buttons in `vp.state`/`cursor` under the run dir (`VSDriver.swift:47-53,72-75`), `GLANCE_VPOINTER_STATE` per run (`VSSession.swift:150`) | per session | **no change** |
| event tags | `VP_TAG_LOCAL/GLOBAL/RAW` are compile-time constants (`dylib/include/vp_tags.h:6-8`, `VSDriver.swift:15-19`); the dylib accepts any tagged event delivered to it (`dylib/src/vp_events.m:207-230`) | delivery is `postToPid(session.pid)` (`VSDriver.swift:144,235,254,273`), never global, and real events carry no tag | **not a conflict**; do not post tagged events globally |
| pasteboard | the private pasteboard is a system-wide named pasteboard `com.heyimteee.glance.vsession.pasteboard` (`dylib/src/vp_pasteboard.m:27-28`); `clearContents` wipes it | two shelf stages stomp each other's item | **shared exclusive**; serial, or a per-slot name |
| global hotkeys | Carbon registration is interposed in-process and never reaches Carbon (`dylib/include/vp_hotkey.h:1-10`); tagged delivery is in-process | hidden hotkeys are per process; the real Carbon tier is shared | declared exclusive with the pasteboard (same shelf stages); real tier serial |
| frontmost app and activation | activation is modelled in-process and never calls the real AppKit activation (`dylib/src/vp_focus.m:126-210`); `focus` reads the real front app (`ctl/Sources/VSObserve.swift:92-101`) | hidden lanes do not change the real front app; a safety failure is global | read-only shared state; parallel safety failures are harness |
| TCC | hidden tier needs no Accessibility (in-process AX, `dylib/include/vp_ax.h`); visible/real needs Accessibility (`tools/vsession/TIERS.md:9`); the away quit Apple event is one prompt | one grant per bundle id; a first-run prompt can steal focus | no hidden change; prompts happen outside a run |
| peer app | `com.heyimteee.glance.dev.peer`, real tier only (`tools/vsession/TIERS.md:9`), launched by `gate-settings.sh` and `verify-release-gate.sh` | one peer must run | declared `peer`, serial with real work |
| hidden watcher | one directory with `watch.pid` and `VIOLATION` (`crates/glance-gate/src/mac.rs:88-111,218-233`) | a violation is global; it stops every lane | **shared**; the run stops and names every stage |
| ports and sockets | the harness socket is per script pid (`scripts/vsession-settings-seam.sh:12-13`, `scripts/vsession-settings-clipping-repro.sh:28-29`), the command FIFO is in the run dir (`VSSession.swift:23-53,124`), no TCP ports | no fixed name | **no change** |
| `CARGO_TARGET_DIR` | inherited allowlisted value (`crates/glance-gate/README.md` § Controlled stage environment); scripts default to `$ROOT/target` (`scripts/settings-interaction-matrix.sh:61`, `scripts/bundle-macos.sh:41`) | cargo's lock serialises builds; a blocked build can hit a stage timeout | **shared exclusive**; declared `cargo_build` until a per-slot target exists |
| `dist/` output | `DIST_DIR="$ROOT/dist"` (`scripts/bundle-macos.sh:39`); names `Glance Harness`, `Glance Clipping Repro`, `Glance Page Build` | the same script in two lanes writes the same bundle | **shared exclusive**; declared `dist_output` |
| evidence names | the runner's stage log is `<tmp>/glance-gate-<pid>-<instance>-<token>.log` (`crates/glance-gate/src/process.rs`), the away dir is per run id, `evidence_archive.py:92-105` suffixes a collision | distinct per lane and run | **no change** |
| fixed `/tmp` app writes | the app's gate paths write `/tmp/glance-gate-settings.log`, `/tmp/glance-pane-sample.txt`, … (`crates/glance-app/src/main.rs:6324,6415,6478,6748,6820,6889,6954,7119,7251,7283,7316`) | shared if two gate-mode apps run; hidden scenarios do not pass the `--gate-*`/visible arguments | latent; re-check when a hidden scenario adopts those arguments |

## Every hidden stage

`Parallel` means it may overlap another stage once the tools have session slots and the plan
below is applied. `Serial` means it needs an exclusive resource today. `Unknown` is serial.

| Stage(s) | Decision | Reason |
|---|---|---|
| `hidden.consistency` | **Serial** | reads `current` (`vsession-hidden-consistency.sh:51`) and stops by name; two sessions inside the script |
| the 22 functional scenario stages, including `scenario.preflight.fixed` (hidden-flow, REG-027, REG-076, activation, menu, REG-T155, close focus, size, scroll, REG-157) | **Parallel with slots, after plan item 6** | virtual pointer, events, focus, data root and run dir are per pid; no pasteboard/hotkeys/dist/cargo. The session-start preflight's own-pid leak check is masked by a sibling at the same point until item 6, so a slots run applies that fix first |
| the 9 `shelf-hotkey` stages (fixed, leak, off ×3) | **Serial against each other; parallel with the rest** | one system-wide named private pasteboard; hotkeys are in-process but declared with it |
| `script.settings-matrix` | **Parallel with non-build stages** | own temp HOME/data and dylib, no `current`; shares `CARGO_TARGET_DIR` |
| `script.settings-seam` | **Serial** | `current` pointer, `stop` by name, `cargo build`, `dist/` |
| `script.settings-clipping` | **Serial** | same as the seam |
| `soak.chained-10` | **Serial** | `current` pointer and `stop` by name (`vsession-soak.sh:21,69`); one session chain |
| `probe.focus.end` | **Serial** | observes the real front app and cursor; epilogue |
| `release-gate.hidden-memory` (deferred) | **Serial** | memory evidence, the repo peer, and the release-gate session; whole host by type |
| `script.quick-build-refusal` (deferred) | Parallel | reads scripts only; no session |

## Ready-to-apply plan for separate session slots

These files are read-only until v1.3.5 (brief). The runner defaults to the state above, so none of
this is required for the default path.

1. **`tools/vsession/ctl/Sources/VSSession.swift`**
   - Replace `cacheRoot()/lock` with `cacheRoot()/slots/<slot>/lock`; claim it with `mkdir`.
     The slot is `--slot N` or `VSESSION_SLOT`, default 0. Put the slot id in `lock/id`.
   - `runDir` becomes `runs/<slot>/<stamp>-<id>` (or `runs/<stamp>-<slot>-<id>`).
   - `stopSession` removes `current-<slot>` and `current-<id>` and the slot's lock; it removes
     the shared `current` only when it still points at this run.
2. **`tools/vsession/ctl/Sources/VSCore.swift`**
   - Add `slot` to `VSSession` (`#[serde(default)]` in Swift: a decoded default).
   - `saveSession` writes `current-<slot>`, `current-<id>` and (in slot 0 / single mode) `current`.
   - `loadSession` order: `--session`, `--slot`/`VSESSION_SLOT` → `current-<slot>`,
     `VSESSION_DIR`, then `current`. Keep the "multiple active sessions" refusal only when no
     slot or session was named.
   - `activeSessionFiles` stays for diagnostics; `stop` without a slot is refused when more than
     one session is active.
3. **`tools/vsession/ctl/Sources/main.swift` and `tools/vsession/scenario/Sources/main.swift`**
   - Parse `--slot` and pass it to `startSession`/`loadSession`; print the slot in the start JSON.
   - `stop`, `state`, `move`, `click`, `key`, `type`, `scroll`, `route`, `cmd`, `capture`, `focus`
     already accept `--session`; prefer it in scripts.
4. **Scripts that read `current` or stop by name**
   - `scripts/vsession-hidden-consistency.sh:37,51,77`: use the `runDir` from the start JSON and
     `stop --session "$RUN_DIR"`.
   - `scripts/vsession-settings-seam.sh:38,45,53`: `stop --session "$RUN_DIR"`.
   - `scripts/vsession-settings-clipping-repro.sh:60,68`: same.
   - `scripts/vsession-settings-page-build.sh:45`: same.
   - `scripts/vsession-soak.sh:21,33,68,69,72`: drop the `current` refusal/check; `stop --session`.
   - `scripts/vsession-compact-time-hidden.sh:27,83,105`: same (not in the gate catalog).
   - `scripts/gate-settings.sh:74,92`, `scripts/verify-release-gate.sh:338,349,443`,
     `scripts/vsession-away-bundle.sh:67,86`: away/visible only; keep serial, but use the run
     directory so a stale `current` cannot stop the user's session.
   - `scripts/vsession-fidelity.py:42,79`, `scripts/vsession-peer-tie.py:48`,
     `scripts/vsession-visible-oracle.py:48,136`: away only; keep serial.
5. **Pasteboard (`tools/vsession/dylib/src/vp_pasteboard.m:27-28`)**
   - Name the private pasteboard `com.heyimteee.glance.vsession.pasteboard.<slot>` from
     `VSESSION_SLOT`; slot 0 keeps the current name for compatibility. Until then the shelf
     stages hold the pasteboard exclusively.
6. **Window band and the preflight proof**
   - `tools/vsession/dylib/src/vp_route.c:110-120`, `vp_hidden.m:132-149`: give each slot a
     sub-band, `base + slot * 8 + rank` (4 slots fit the 32-level band).
   - `tools/vsession/dylib/src/vp_preflight.m:74-105` and
     `tools/vsession/scenario/Sources/Scenarios.swift:248-278`: fail `hidden_not_routable` when
     the WindowServer answer is **any** window in the hidden band (level in the band), not only
     this pid, and record its owner. This restores the proof with overlapping siblings.
7. **Build output**
   - `scripts/bundle-macos.sh:39,41` and `scripts/bundle-macos-quick.sh:20`: read an explicit
     `GLANCE_DIST_DIR`/`CARGO_TARGET_DIR` so a build stage can use `dist-<slot>/` and
     `target-<slot>/`; `scripts/settings-interaction-matrix.sh:61` takes the same target.
   - Until then the runner declares `cargo_build` and `dist_output` exclusive, which is why the
     estimates are capped by the three build stages.
8. **No change needed** for the run directory, temp `HOME`/`GLANCE_DATA_DIR`, the harness socket
   (`$$`), the command FIFO, evidence names, TCC or the hidden watcher. The watcher's `VIOLATION`
   stays global by design: one watcher is the point.

## Consequences

- The default (one lane, one slot, no pointers) is today's serial runner. Existing journals,
  stored verdicts, resume and nightly are unchanged; the journal schema is 4 only because a
  stopped lane records `not_finished`.
- More lanes gain nothing for session stages until the tools have slots. The dry run says so and
  names the limit.
- With slots but today's scripts, the four `single_session` stages hold every slot: the full
  hidden gate estimates 594 s at two lanes and 553 s at four, against 669 s serial. After the
  script change, four lanes estimate 309 s, capped by the 288 s soak; without the soak the cargo
  chain caps it at 231 s. A Settings edit is capped by the same three build stages (211 s); a
  Notch edit by the nine pasteboard stages (66 s). These are catalog costs, not Mac measurements.
- A cursor/front change during parallel work is reported as harness with every running stage
  named and a serial repeat requested. That is deliberate: one lane's synthetic input cannot be
  attributed to another lane's stage.

## How enforced

- `crates/glance-gate/tests/lanes.rs`: 1-lane plan order, one-slot serialisation, four-slot
  overlap, pasteboard exclusion, long-chain spare-lane choice, solo stages, determinism, the
  catalog declarations, a randomised 200-plan no-common-resource-overlap proof, and the reported
  estimate table.
- `crates/glance-gate/tests/lanes_run.rs`: one lane equals the serial runner (report and journal),
  two lanes overlap, one slot serialises, the first failure ends the sibling as `not_finished`,
  a parallel safety failure is harness and names both stages, a watcher violation ends both, one
  guard sampler covers both lanes, a call reduces new starts to one background lane, real input
  reduces them to one lane, a stored pass needs no lane, and a solo stage runs beside nothing.
- The dry run prints the schedule, the estimate and the limiter; `--lanes 5` and
  `--session-slots 0` exit 64.
- The Mac behaviour (real WindowServer, real pasteboard, the full hidden gate on the Mac) is not
  verified here; it needs the lead's Mac OK.

## Addendum (2026-12-10, Wave 4 rounds 3–5): slot > 0 hover scenarios are unproven

Parallel-lane evidence on the MacBook, hidden tier only:

- The initial probe (2026-12-09) ran slots 0 and 1 simultaneously with both passing.
- Since then, slot 1 consistently goes silent: the dylib installs, `state`/`preflight`
  answer (panel at its slot sub-band level), then the app process exits without a crash
  report — `Glance.log` stops after `diag.session_start` + one `hover.decision disarm`
  (290 bytes), stdout stays empty, and the pid is gone by the time the FIFO is polled
  again. Slot 0 running concurrently is unaffected. No product single-instance check was
  found in this repo (the table above stands: several instances of one bundle are legal,
  launched by executable path), and every tools-side resource (HOME, data dir, vp
  log/cmd/state, dylib copy, pasteboard name, hidden sub-band) is per-slot.
- The tools therefore fail closed: `startSession` runs a post-preflight liveness command
  and stops/releases the slot with an error that distinguishes *app exited after
  preflight* (pid gone) from *app unresponsive* (pid alive, command timed out). A leaked
  slot lock from a timed-out start no longer wedges later runs.
- Until the second-instance exit is diagnosed Mac-side (Rune/WindowServer behaviour in
  the external runtime is the remaining suspect space), **hover/interaction scenarios on
  slot > 0 are unproven**: parallel lanes may start and preflight, but do not trust a
  slot > 0 pass/fail beyond preflight. Serial (slot 0) hidden proofs are unaffected.
  The Mac-side hidden watcher also tracks only the slot 0 pid (outside this repo).

## Addendum (2026-12-20, Wave 13): below-wallpaper slot clamp and hidden-watch slot-1 band

- `vp_route_hidden_slot_level` now clamps hidden slots to `0..=1` with `VP_MAX_HIDDEN_SLOT 1`
  and `VP_HIDDEN_BAND 16`: slot 0 = `base + 0..7`, slot 1 = `base + 8..15`, both strictly
  below the wallpaper layer `base + 17` (`base + 15 < base + 17`). Slots 2 and 3 previously
  mapped to `base + 16..31` and risked touching the wallpaper stack; they and negative slots
  clamp safely into `0..=1`. `VSCore.swift`, the ctl/scenario CLIs and the glance-gate
  schedule reject slots >= 2 / `--session-slots` > 2 with an error noting wallpaper begins at
  `base + 17` (two hidden session slots, two concurrent session lanes max).
- Wave 12B source inspection finding: `~/dev/glance-v13/hidden-watch/main.swift:25`
  hardcodes `bandTop = minimumWindow + 7` (slot 0 only) and needs
  `min(desktopWindow - 1, minimumWindow + 15)` from the watcher owner to allow slot 1 without
  killing it.
