# Glance glossary

One meaning per term. Use these words in issues, ADRs, commit messages, test names, code
identifiers and UI copy. If a concept is missing, add it here before using a new word for it.

Status: written 2026-12-06 against `renewal/integration` (`b288be7`: v1.3.3 plus the #90
diagnostic log). Entries marked **target** name a destination from spec #88 that is not in the
code yet; the entry says where it will live. Historical documents may still use an avoided
synonym; new documents and code must not.

Each entry has the same three parts:

- **Definition** — the only meaning the term has.
- **Code** — where it lives today (repo-relative path, symbol).
- **Avoid** — words that must not be used for this concept (and, where stated, what they mean
  instead).

## Contents

- [Notch lifecycle](#notch-lifecycle)
- [Core mechanics](#core-mechanics)
- [Shelf](#shelf)
- [Media](#media)
- [Settings](#settings)
- [Verification and process](#verification-and-process)
- [Words that must stay qualified](#words-that-must-stay-qualified)

## Notch lifecycle

### Phase

The notch's lifecycle and visibility state. Exactly one of: Warm Dormant, Deep Dormant,
Compact Pill, Expanded Notch.

- **Code:** `NotchPhase`, `crates/glance-core/src/machine.rs`.
- **Avoid:** state (a phase is one field of the state), mode, tier, stage. The release gate has
  *stages*, and memory has *ceilings*; neither is a phase. Other lifecycles always carry their
  qualifier: **Media Session Phase**, **Settings Focus Phase**.

### Warm Dormant

The dormant phase with a retained, fully transparent surface: alpha 0, no drawable callbacks,
no pointer polling, and a reveal that can start immediately.

- **Code:** `NotchPhase::WarmDormant`, `crates/glance-core/src/machine.rs`.
- **Avoid:** warm (alone), Tier 0a, settled, parked. Settled is a memory-sample property; parked
  is not a phase.

### Deep Dormant

The dormant phase entered after the deep-dormant timeout: the surface/device is released and
ephemeral caches are trimmed, so the next reveal must prewarm.

- **Code:** `NotchPhase::DeepDormant`, `crates/glance-core/src/machine.rs`;
  `NotchConfig::deep_dormant_timeout`.
- **Avoid:** deep (alone), Tier 0b, asleep, idle.

### Compact Pill

The live-activity phase beside the hardware notch: a 460 pt visual pill (408 pt for a battery
alert) on a fixed 680 × 52 pt canvas, showing music or battery.

- **Code:** `NotchPhase::CompactPill`, `crates/glance-core/src/machine.rs`;
  `NotchDimensions::COMPACT_PILL_*`, `crates/glance-core/src/display.rs`.
- **Avoid:** compact (alone), mini, Tier 1. "Compact" also names the compact time overlay,
  which is a UI element, not a phase.

### Expanded Notch

The content phase: the 640 × 190 pt shell that hosts Home or Shelf.

- **Code:** `NotchPhase::ExpandedNotch`, `crates/glance-core/src/machine.rs`;
  `NotchDimensions::EXPANDED_*`, `crates/glance-core/src/display.rs`.
- **Avoid:** open (a result, not a phase), expanded (alone), Tier 2.

### Reveal

The transition from Warm Dormant, Deep Dormant or Compact Pill to Expanded Notch, including the
hover delay and any prewarm that happens inside it.

- **Code:** `PlatformEvent::PointerEnteredNotch` handling and
  `ShellPresentation::begin_expand`, `crates/glance-core/src/machine.rs` and
  `crates/glance-core/src/presentation.rs`.
- **Avoid:** wake (a wake is an input cause), open, show, pop. "Reveal" is the whole transition;
  the first drawn frame is not the reveal.

### Collapse

The transition from Expanded Notch back to Compact Pill or a dormant phase.

- **Code:** `ShellPresentation::begin_collapse`, `crates/glance-core/src/presentation.rs`;
  the collapse deadline and `maybe_schedule_collapse` in `machine.rs`.
- **Avoid:** close, hide, dismiss. Close is a Settings-window action; dismiss is a deliberate
  user gesture and a *cause* of collapse.

### Wake

A platform input that can start a reveal: pointer entry, a synthetic wake from the passive edge
monitor, or an explicit notch probe. A wake is not the reveal and does not by itself expand.

- **Code:** `PlatformEvent::PointerEnteredNotch` and `PointerWakeArmed`,
  `crates/glance-core/src/platform.rs`; synthetic-wake handling in `machine.rs`.
- **Avoid:** reveal, hover, open.

### Hover Delay

The wait between the pointer entering the notch region and the reveal beginning. The default is
100 ms; prewarming happens inside it.

- **Code:** `NotchConfig::hover_delay`, `crates/glance-core/src/machine.rs`.
- **Avoid:** dwell, hover timeout, hover debounce. The 120 ms synthetic-hover debounce
  (`SYNTHETIC_HOVER_DEBOUNCE`) is a separate mechanism for the passive monitor.

### Prewarm

Creating the drawing surface/device during the hover delay without showing content, so the
first visible frame is cheap. A prewarmed surface can be released again if the pointer leaves.

- **Code:** `NotchMachine::prewarm_for_wake`, `prewarmed_surface` and
  `park_prewarmed_surface`, `crates/glance-core/src/machine.rs`.
- **Avoid:** warm-up, preload, prefetch.

### GPU Drop

Releasing the overlay GPU device while remaining in Warm Dormant, leaving caches warm. This is
not entering Deep Dormant.

- **Code:** `ReleaseGpuSurface` / `PlatformCommand::ReleaseGpuSurface`,
  `crates/glance-core/src/platform.rs`; release deadline in `machine.rs`.
- **Avoid:** park, deep park, teardown.

### Surface

The notch's drawing target: today the GPU device and render surface hosted by the panel, after
v1.5.0 the native layer tree. It can be prewarmed, created on demand or dropped.

- **Code:** `prewarmed_surface`, `ParkGpuSurface`, `ReleaseGpuSurface`,
  `crates/glance-core/src/machine.rs` and `platform.rs`.
- **Avoid:** overlay (the current code word for the whole window), panel, canvas, window.

### Panel

The always-on-top window that hosts the notch and its surface.

- **Code:** the always-on-top overlay window; its status and event delivery live in
  `crates/glance-macos/src/window.rs` (`OverlayWindowStatus`). The target native host is an
  `NSPanel`.
- **Avoid:** overlay (means the whole arrangement today), window (Settings is also a window),
  surface.

### Canvas

The fixed coordinate space the notch draws into: 680 pt wide in every phase, 44/52/220 pt tall
for dormant/compact/expanded, so the panel origin never moves when the shell grows.

- **Code:** `NotchDimensions::WARM_DORMANT_CANVAS_*`, `COMPACT_PILL_CANVAS_*` and
  `OVERLAY_CANVAS_*`, `crates/glance-core/src/display.rs`.
- **Avoid:** screen, display, window, frame. Canvas is the drawing space, not the visible shape.

### Shell

The visible notch silhouette drawn on the canvas: the closed pill or the expanded notch, with
its central core and concave shoulders.

- **Code:** `NotchDimensions`, `crates/glance-core/src/display.rs`; `ShellPresentation` and
  `shell_rect`, `crates/glance-core/src/presentation.rs`.
- **Avoid:** surface, panel, canvas, window.

### Housing

The physical camera-housing cutout at the top centre of the display, which the shell visually
continues.

- **Code:** `NotchGeometry`, `crates/glance-core/src/display.rs`.
- **Avoid:** notch (ambiguous: the product surface or the hardware), cutout.

### Wing

The left or right segment of a compact pill outside the housing, carrying the compact live
activity.

- **Code:** `COMPACT_PILL_WING_EXTRA` and the `*-wing` keys in
  `crates/glance-ui/src/battery.rs`, `crates/glance-core/src/display.rs`.
- **Avoid:** side, column, panel.

### Reveal Hold (target)

One independent reason the notch stays revealed (pointer, drop, share, Settings preview, ...).
The target core keeps a set of holds instead of the current `hovered`/`dismissed` booleans.

- **Code:** today `hovered`, `dismissed`, `drop`, `share` and `close_fenced` fields in
  `crates/glance-core/src/machine.rs`; target `RevealHolds` in spec #88.
- **Avoid:** hover (one hold among several), latch, flag.

### Presentation

A derived, read-only view model that maps domain state to what Settings displays, for example
a calendar permission caption or a memory figure with its label.

- **Code:** `CalendarPresentation`, `MediaHelperPresentation`, `MemoryPresentation`,
  `MotionPresentation`, `crates/glance-core/src/settings.rs`.
- **Avoid:** using it for the shell's entrance geometry. The module `presentation.rs` and
  `ShellPresentation` are the current home of shell entrance animation; new text calls that
  **shell entrance**, and the target type model renames the module `shell_entrance`
  (13-project-process §7.3). "Presents" for a GPU frame is also avoided.

## Core mechanics

### Step

The pure transition `(state, event, now) -> (state, effects)`. All decision-making happens here;
no platform work runs inside it.

- **Code:** `NotchMachine::handle(event) -> Effects<PlatformCommand>`,
  `crates/glance-core/src/machine.rs` (the current name; the target interface is
  `step(state, event, now)`).
- **Avoid:** tick, update, reduce (unless describing the pattern), frame.

### Event

An input to the step: a platform notification, a timer completion, or a user action delivered
as data.

- **Code:** `PlatformEvent`, `crates/glance-core/src/platform.rs`.
- **Avoid:** notification, message, callback. A diagnostic log event is a different thing and is
  always qualified as a **diagnostic event**.

### Effect

Data returned by the step describing platform work to perform. Effects are values; the core
performs no I/O.

- **Code:** `Effects<PlatformCommand>` (from `rune_core::machine`), used throughout
  `crates/glance-core/src/machine.rs`.
- **Avoid:** action, side effect, command (a command is one item inside an effect list).

### Command

One typed platform instruction carried by an effect, for example show the overlay or release the
GPU surface.

- **Code:** `PlatformCommand`, `crates/glance-core/src/platform.rs`.
- **Avoid:** effect, message, op.

### Deadline

A future instant the core owns and must be woken for. The core is the only owner of deadlines;
the platform only delivers the timer.

- **Code:** `next_deadline`, `pending_hover_enter`, `pending_deep_dormant`,
  `pending_gpu_release`, `crates/glance-core/src/machine.rs`.
- **Avoid:** timer (the platform mechanism), timeout (a duration), delay.

### Fence

A guard that makes stale or unwanted work inert: a generation token rejects a callback from an
older attempt, and the dismissal fence keeps a just-dismissed notch closed until the pointer
really leaves. A fence is not a gate.

- **Code:** `Seq`/`Attempt` tokens from `rune_core::machine`, `pending_*` fields, and
  `close_fenced` in `crates/glance-core/src/machine.rs`.
- **Avoid:** gate, lock, guard (a guard is a regression test).

### Platform Bridge

The seam through which the core sends commands to, and receives events from, a platform
implementation.

- **Code:** `PlatformBridge`, `crates/glance-core/src/platform.rs`; the production executor is
  the effect match in `crates/glance-app/src/main.rs`; the test implementation is
  `FakePlatform`.
- **Avoid:** adapter (an adapter is a concrete integration, e.g. the media adapter), port.

### Adapter

A concrete macOS implementation of an integration: it translates system APIs to core data and
commands.

- **Code:** `crates/glance-macos/src/media_adapter.rs`, `calendar.rs`, `battery.rs`,
  `display.rs`, `hover.rs`; `crates/glance-core/src/media_adapter.rs` for the parsed protocol.
- **Avoid:** bridge, driver, provider. A media **source** is a provider of Now Playing, not an
  adapter.

### Notch Session

The coordinator that pairs the pure notch machine with one platform bridge, dispatching events
and executing returned commands.

- **Code:** `NotchSession<P: PlatformBridge>`, `crates/glance-core/src/machine.rs`.
- **Avoid:** session (alone), app, controller.

## Shelf

### Shelf

The expanded-notch tab that stages file references and text snippets for later use, plus the
model and store behind it.

- **Code:** `NotchTab::Shelf`, `crates/glance-core/src/machine.rs`;
  `crates/glance-core/src/shelf.rs`; UI in `crates/glance-ui/src/shelf.rs`.
- **Avoid:** clipboard, tray, drawer.

### Shelf Entry

One persisted staged payload: a file reference or an exact text snippet.

- **Code:** `ShelfEntry::{File, Text}`, `crates/glance-core/src/shelf.rs`.
- **Avoid:** item, card, row. Those are view or layout words.

### Shelf Tile

The UI view of one Shelf Entry. A tile is not the model and owns no payload lifetime.

- **Code:** `crates/glance-ui/src/shelf.rs`; the target type is `ShelfTile`.
- **Avoid:** card, item, cell.

### Finder Reference

A Shelf Entry that points at a file the user owns. Glance never moves, overwrites or deletes it,
even when the entry is removed.

- **Code:** `ShelfEntry::File`, `ShelfFile` bookmarks and path resolution,
  `crates/glance-core/src/shelf.rs`; drop classification in
  `crates/glance-core/src/drop_payload.rs`.
- **Avoid:** original (ambiguous), linked file, external item.

### Glance-Owned Copy

A payload whose only copy lives in Glance's Drop Cache: a pasted image, a file promise, or the
17th item evicted from the Shelf. Under spec #88 decision 9, removing or evicting it moves it to
the macOS Trash through the [`PayloadTrash`](#trash) seam; it is never silently unlinked.

- **Code:** `crates/glance-core/src/drop_payload.rs` (`PayloadTrash`,
  `drop_cache_path_for_home`) and the eviction path in `crates/glance-core/src/shelf.rs`.
- **Avoid:** cached file, temp file, managed copy.

### Trash

The macOS user Trash: the recoverable destination for a Glance-Owned Copy removed from the Shelf
or evicted by the item cap. The Drop Cache hands the payload and its friendly name to one small
seam, so core tests use a recording fake and the macOS adapter uses `NSFileManager`. When the
Trash refuses, the payload stays in the cache for a later retry and the failure is logged; it is
never unlinked as a fallback. Replacing the file on disk remains the user's action; Glance only
moves its own copy. Finder References never go to the Trash.

- **Code:** `PayloadTrash` and `TrashError`, `crates/glance-core/src/drop_payload.rs`;
  `MacPayloadTrash`, `crates/glance-macos/src/trash.rs`.
- **Avoid:** delete, recycle bin, quarantine. Quarantine is the separate corrupt-file backup.

### Drop Cache

The content-addressed directory under the data root that holds Glance-Owned Copies and their
exports. It is not a general cache: payloads are removed only by the Shelf ownership policy,
through the Trash seam.

- **Code:** `DataRoot::drop_cache_dir`, `crates/glance-core/src/data_root.rs`;
  `default_drop_cache_path`, `crates/glance-core/src/drop_payload.rs`.
- **Avoid:** temp dir, cache folder, payload store.

### Outbound

Any path that hands a Shelf Entry to another app or the filesystem: drag-out, copy, Share,
AirDrop, Reveal in Finder, Quick Look. One entry, one outbound policy.

- **Code:** `crates/glance-macos/src/drop.rs`, `airdrop.rs`, `quicklook.rs`,
  `pasteboard.rs`; the target is one outbound resolver in spec #88.
- **Avoid:** export (reserved for the Drop Cache `Exports/` directory), share (one outbound
  kind).

## Media

### Source

A provider that can report what is playing: Apple Music, Spotify, or the system-wide Now
Playing publication. A source is not the track and not the helper process.

- **Code:** `MediaProvider::{AppleMusic, Spotify, MediaRemote}`,
  `crates/glance-core/src/media.rs`; the target interface is `MediaSource`.
- **Avoid:** provider (use only in prose about the system, not as the domain term), player,
  adapter.

### Now Playing

The macOS system-wide media publication consumed through MediaRemote. It is the fallback source
for apps that do not publish through Apple Music or Spotify, and the display name of that
source.

- **Code:** `MediaProvider::MediaRemote`, display name `"Now Playing"`, `media.rs`;
  `AdapterNowPlaying`, `crates/glance-core/src/media_adapter.rs`.
- **Avoid:** media (too broad), current track, player.

### Media Session

The lifecycle of finding and following a media source: Idle, Probing, Active, Grace, Backoff,
Stopped.

- **Code:** `MediaSession`, `MediaSessionPhase`, `crates/glance-core/src/media_session.rs`.
- **Avoid:** session (alone), helper session. The helper is a process; the session is the
  state machine.

### Media Helper

The Perl process that queries MediaRemote for the system-wide Now Playing item. It is a
transport detail behind the system source, not a source itself.

- **Code:** `vendor/mediaremote-adapter/mediaremote-adapter.pl`; adapter paths and supervision
  in `crates/glance-macos/src/media_adapter.rs` and `crates/glance-core/src/media_adapter.rs`.
- **Avoid:** adapter (the Rust side), source, daemon.

### Session Truth

The single authoritative answer to "what is playing, where in the track, and with which
artwork": one playback clock, one media session state machine and one artwork store. A source
may be stale or absent; session truth never fabricates a value.

- **Code:** `MediaState` and `PlaybackClock`, `crates/glance-core/src/media.rs`,
  `media_clock.rs`, `media_session.rs`, `media_artwork.rs`; recorded in
  [ADR 0002](docs/adr/0002-media-session-truth.md).
- **Avoid:** media truth, playback truth, clock truth. Those are labels, not terms.

### Playback Clock

The only source of elapsed and remaining time. Provider observations are measurements, not
time; the clock anchors them at the local receipt instant and advances locally only while
playing.

- **Code:** `PlaybackClock`, `crates/glance-core/src/media_clock.rs`; anchoring rules in
  `crates/glance-core/src/media.rs` and ADR 0002.
- **Avoid:** timer, position (a measurement), progress bar.

## Settings

### Settings Tab

One item in the Settings sidebar that selects a page: General, Media & Calendar, or Memory &
Performance.

- **Code:** `SettingsTab`, `crates/glance-core/src/platform.rs`; sidebar construction in
  `crates/glance-macos/src/settings_window.rs`.
- **Avoid:** pane, section, page. A tab navigates; a page is the content it selects.

### Settings Page

The content document for the selected Settings Tab, containing that tab's rows. **Page** is the
chosen word for this concept; `pane` and `tab` are not synonyms for it.

- **Code:** the `pages` module and page construction in
  `crates/glance-macos/src/settings_window/pages.rs` and
  `crates/glance-macos/src/settings_window.rs`; target `SettingsPage` in the audit's type model
  (13-project-process §7.3).
- **Avoid:** pane (always), tab (that is the navigation item), view, panel.

### Settings Row

One declarative setting in a page: id, label, detail, control kind, binding, default, range and
apply semantics. A row is data; the view renders it.

- **Code:** today hand-wired in `crates/glance-macos/src/settings_window/{pages,views}.rs`;
  target `SettingsRow` and the `SettingsRegistry` in spec #88.
- **Avoid:** control, cell, field, item.

### Settings Page Completeness

The one check that a Settings page renders all of itself: every expected row present, non-zero,
inside the page document and visible, the document exactly as tall as its content, and the active
page's scroll filling the pane rectangle the window's layout intends. The product logs the
geometry record and verdict (`settings.geometry`) at every open, page switch, resize, appearance
change and close; the harness runs the same function on a typed snapshot.

- **Code:** `SettingsGeometry`, `check` in `crates/glance-core/src/settings_geometry.rs`; the
  AppKit snapshot and event in `crates/glance-macos/src/settings_window/geometry.rs`.
- **Avoid:** layout audit, QA check, assertion (a check is one assertion inside a gate).

### Settings Session

The pure Settings controller state: the model plus the one-shot timers the window may own. It
does not own a thread or a poll loop.

- **Code:** `SettingsSession`, `crates/glance-core/src/settings.rs`.
- **Avoid:** session (alone), window, controller.

### Focus Session

The current activation handoff around Settings: capture the frontmost app before Settings
appears, invalidate the capture if the user switches away, and return it once on close. Spec #88
decision 11 replaces Settings with a non-activating panel and no focus restore; when that lands,
the capture/restore path is deleted and this term retires with it.

- **Code:** `SettingsFocusSession`, `SettingsFocusPhase`, `crates/glance-core/src/focus.rs`;
  policy in [ADR 0003](docs/adr/0003-focus-safety.md).
- **Avoid:** focus (alone), activation session, app switch.

### Preview

The Settings control that temporarily plays the notch motion so the user can judge a setting.
Closing Settings collapses a running Preview.

- **Code:** `preview_*` fields and `previewChanged:` / `previewFinished:` in
  `crates/glance-macos/src/settings_window.rs`; preview events in `machine.rs`.
- **Avoid:** demo, animation, sample.

## Verification and process

### Test Tier

The environment a check runs in. One or more of: **headless** (cargo, no window),
**hidden** (below-wallpaper virtual session), **visible** (visible virtual session), **real-cursor**
(real HID input), **real-display-perf** (release-gate real-display memory/present evidence).

- **Code:** `docs/regressions.md` ledger vocabulary; `tools/vsession/TIERS.md`; enforced by
  `crates/glance-core/tests/regression_guards.rs`.
- **Avoid:** tier alone. The old notch "memory tiers" (Tier 0a/0b/1/2) are **Phases**; a memory
  number attached to a phase is a **phase ceiling**.

### Gate

The release certification suite: the hidden/visible/real checks, record verification and the
`--final` token. The gate certifies a release; it is not part of the product (the current
in-app implementation is removed by ADR 0009).

- **Code:** `scripts/verify-release-gate.sh`, `scripts/vsession-mac-gate.sh`,
  `scripts/gate-settings.sh`; target one gate binary in spec #88.
- **Avoid:** fence (the state-machine guard), guard (a regression test), harness (the driver).

### Stage

One named step of a gate run with its own timing or memory budget: first switch, Preview, cold
open. A stage is not a phase, and not the core's `Step`.

- **Code:** `gate::note_build_stage`, `crates/glance-macos/src/settings_window/gate.rs`;
  stage lines in `scripts/verify-release-gate.sh`; target stage ids in `release.toml`
  (ADR 0006).
- **Avoid:** phase, step (the core transition), check (one assertion inside a stage).

### Stage Host

A Mac the gate runs on from a second, non-admin macOS account whose session nobody watches
(the internal Stage tool, `heyimteee/stage`). `GLANCE_STAGE=1` marks it. The visible and
real-cursor tiers run there without the user being away: the approval is synthesized, guards
judge only that session, and real input comes from Stage's `stage-input`. Its display is
virtual (120 Hz, simulated notch), so it cannot certify the physical panel.

- **Code:** `HostProfile::Stage` in `crates/glance-gate/src/plan.rs`;
  `STAGE_HOST_NOT_APPLICABLE` in `crates/glance-gate/src/catalog.rs`; how to run it and what it
  proves: `docs/gates-stage-host.md`; timing there is regression detection, not certification
  (ADR 0014).
- **Avoid:** "a stage" for the host (a **Stage** is a gate step), test account, twin.

### Lane

One of up to four execution tracks a Gate plan can use. A lane is an output of the scheduler,
not a property of a stage: the same stage may take any free lane in a different run.

- **Code:** `crates/glance-gate/src/schedule.rs`; `--lanes` on `glance-gate plan|run`.
- **Avoid:** thread, worker, queue. A lane executes one stage at a time; the scheduler is one
  event loop, not a thread pool.

### Session Slot

One virtual-session slot: a run directory, its lock and its `current-<slot>` pointer. The tools
today have one slot; the pool is a host capability, not a property of a stage.

- **Code:** `crates/glance-gate/src/schedule.rs` (`ScheduleOptions::session_slots`); planned in
  `tools/vsession/ctl` (ADR 0013).
- **Avoid:** session (alone; a Test Session is one run), lane (a lane is a scheduler track).

### Exclusive Resource

A typed thing a stage holds alone while it runs: a session slot, the pasteboard, the hotkeys,
the real focus, `dist/`, the shared cargo target, the peer app, or the whole host. Two stages
with a common exclusive resource never overlap.

- **Code:** `Stage::resources`, `Resource`, `Held` and `Holdings` in
  `crates/glance-gate/src/{stage,schedule}.rs`.
- **Avoid:** lock (the tool's file lock is one mechanism), semaphore, mutex.

### Not Finished

The outcome of a stage that was running when another stage failed or the environment stopped the
run. It is neither a pass nor a failure; it is never stored and never resumed.

- **Code:** `StageOutcome::NotFinished`, `crates/glance-gate/src/verdict.rs`; the lane stop
  paths in `crates/glance-gate/src/run.rs`.
- **Avoid:** aborted, cancelled, skipped (a skip is an absent optional program), interrupted
  (an interrupt is an environment stop; the stages it ends are not finished).

### Stored Verdict

A pass a Gate stage earned earlier, reused only when the stage definition and every resolved
input are identical. File inputs are content digests (app bundle, tools, scripts, source tree);
host facts and keyed allowlisted environment values are recorded as facts. Never mtimes or
ambient checkout paths; only passes are stored, and a later failure for the same key deletes
the pass.

- **Code:** `crates/glance-gate/src/stored.rs`; the journal's `stage_finished.key`;
  `--stored-verdicts` and `--fresh` on `glance-gate run`.
- **Avoid:** cache, memoization, remembered pass. A stored verdict is evidence tied to exact
  inputs, not a shortcut that skips proving.

### Harness

The product-external apparatus that drives and observes the app for tests: the scenario runner,
the virtual session and the gate client. The target harness is its own executable that links
the app library and speaks the typed protocol; no harness code ships in the app.

- **Code:** today `--glance-harness=*` and `qa_*` hooks in `crates/glance-app/src/main.rs` and
  `crates/glance-macos/src/settings_window.rs`, plus `tools/vsession/` and `scripts/vsession-*`;
  target `glance-harness` (spec #88, ADR 0010).
- **Avoid:** gate, tests, QA. "QA" names the old hooks, not the architecture.

### Scenario

A named, declarative sequence of harness steps plus the state and invariants expected after
them. A scenario is data; the assertion is the test.

- **Code:** `tools/vsession/scenario/Sources/Scenarios.swift`; harness entry modes
  (`--glance-harness=<name>`); target declarative `[Step]` in ADR 0010.
- **Avoid:** test, script, case. "Script" is the bash orchestration, not the scenario.

### Harness Protocol

The one typed request/response seam between product and harness: `snapshot`, `act`, `wait`, with
invariants checked after every step. Line-delimited JSON over a local socket; no log scraping.

- **Code:** `crates/glance-core/src/harness.rs` (feature `harness`) defines the typed messages
  and the one check; `crates/glance-app/src/harness_socket.rs` serves them over a Unix socket
  in dev/test builds; `scripts/vsession-harness.py` is the hidden-tier client. The older
  `qa_*` functions, `GATE_*` prints and `LiveAppDriver` line JSON remain to be migrated.
- **Avoid:** QA API, debug API, log protocol.

### Snapshot

The product-authored, typed state of the app at one instant: windows, focus, Settings rows and
controls, notch phase, memory and metrics.

- **Code:** `Snapshot`, `SettingsSnapshot` and `SettingsFocus` in
  `crates/glance-core/src/harness.rs`; the live AppKit side is
  `crates/glance-macos/src/settings_window/harness.rs`.
- **Avoid:** screenshot (a capture is pixels), dump, state log.

### Act

One typed harness command applied to the product: hover, click a control id, key, scroll, show a
page, resize, activate or resign.

- **Code:** `Action` in `crates/glance-core/src/harness.rs`; the Settings slice
  (open, close, reopen, show page, resize) is served by `crates/glance-app/src/harness_socket.rs`.
- **Avoid:** action (ambiguity with user actions), input (the input hub owns input).

### Wait

A harness request to wait for a predicate or a product deadline, with a timeout, instead of
sleeping for a fixed wall-clock interval.

- **Code:** `Predicate` and `RequestKind::Wait` in `crates/glance-core/src/harness.rs`; served
  by `crates/glance-app/src/harness_socket.rs`.
- **Avoid:** sleep, delay, poll.

### Test Session

One isolated run of the virtual session: its own temporary `HOME` and data root, a slot lock,
and an exact process id. Test sessions never touch production data.

- **Code:** `tools/vsession/ctl`, `tools/vsession/dylib`; the lock and identity checks in
  `scripts/vsession-*.sh` and `tools/vsession/tests/`; the slot lock is planned in ADR 0013.
- **Avoid:** session (alone), run (a run is one gate execution), instance.

### Canary

A deliberately broken build or configuration used to prove that a check can fail. A canary that
passes means the check is not discriminating.

- **Code:** `tools/vsession/canaries/`, `scripts/vsession-canary-identity.sh`,
  `--expect-fail` handling in the gate.
- **Avoid:** alert, monitor, experiment. A canary is a negative control, not a runtime warning.

### Calibration Record

The evidence-bound record of the visible/real measurements that cannot be repeated cheaply
(real-cursor behaviour, absolute memory). The target record is keyed to the macOS build,
hardware/display, tool binaries and protocol; `--final` verifies it instead of re-running the
away ceremony.

- **Code:** `scripts/vsession-calibration.py`, `tools/vsession/calibration/`; the
  environment-bound key and the re-record path are recorded in REG-194; the target is ADR 0010.
- **Avoid:** certificate, baseline, calibration file.

### Settled

A memory sample taken on the late plateau: at least 14 s after the last activity, with two
readings within 1 MB and no notch frame presented between the early reading and the plateau.
Settled is a measurement property, not a phase or an animation state.

- **Code:** `StageSettlement`/`SettleSample` in `crates/glance-core/src/telemetry.rs`,
  `settled_footprint_bytes` in `SettingsSession`, `crates/glance-core/src/settings.rs`;
  sampling in `scripts/verify-release-gate.sh`.
- **Avoid:** stable, idle (idle is CPU; Deep Dormant is the idle phase), done.

### Peak

A 40 ms stage-local maximum memory reading, used as advisory evidence. A peak is not a ceiling
and does not fail a run by itself.

- **Code:** `session_peak_bytes` in `SettingsSession`, `crates/glance-core/src/settings.rs`;
  sampling in `scripts/verify-release-gate.sh`.
- **Avoid:** high-water mark, ceiling.

### Ceiling

A user-approved maximum that fails the gate when exceeded. Ceilings are never loosened silently
and are not environment-overridable in `--final`.

- **Code:** the authoritative file is `release.toml` at the repo root. `crates/glance-core/build.rs`
  compiles it into `glance_core::ceilings`, `scripts/release_ceilings.py` reads it for the shell
  gate, and the calibration record stores its digest. See ADR 0006.
- **Avoid:** limit, target, budget. A budget is advisory; a ceiling is a contract.

### Budget

An advisory target used for design and trend reporting. Missing a budget is a warning, not a
gate failure; a ceiling is the failing limit.

- **Code:** performance budgets in `docs/` and the audit; target in `release.toml` beside the
  ceilings.
- **Avoid:** ceiling, limit.

### Exception

A named, dated, user-approved relaxation of one ceiling for one certification, with a reason and
an expiry. An undocumented exception is a defect (REG-147, REG-179).

- **Code:** recorded in `docs/regressions.md` and the release record; target a table in
  `release.toml`.
- **Avoid:** allowance, waiver, temporary limit.

### Certification

A gate run bound to a commit and its evidence records that produces a token. A release consumes
a certification; it does not create one.

- **Code:** `scripts/verify-release-gate.sh --final`; target one `run.json` plus manifest
  (ADR 0010).
- **Avoid:** release, pass, sign-off.

### Regression Ledger

The single list of known bugs, each with its cause, the test(s) that would catch it, its test
tier and whether the red was observed: `docs/regressions.md`.

- **Code:** `docs/regressions.md`; validated by
  `crates/glance-core/tests/regression_guards.rs::reg_000`.
- **Avoid:** test list, backlog, changelog.

### Guard

A test that fails if a fixed bug or forbidden pattern returns. A guard is a test, not a gate and
not a fence.

- **Code:** `crates/glance-core/tests/regression_guards.rs`; `// REG-NNN` tags beside tests.
- **Avoid:** gate, fence, check (a check is one assertion inside a gate).

### Diagnostic Log

The one always-on product log: `<data root>/Logs/Glance.log`. Structured, bounded, rotated and
privacy-aware. Not a tracing framework: log state transitions, never per-frame or sampled data.

- **Code:** `crates/glance-core/src/diag.rs`; started once in `crates/glance-app/src/main.rs`;
  design recorded in ADR 0011.
- **Avoid:** trace, console, stderr, debug log.

### Diagnostic Event

One line in the diagnostic log: a level, a stable `area.event` code, and `key=value` fields.

- **Code:** `diag::event(Level, "area.event").field(..).private(..).emit()`,
  `crates/glance-core/src/diag.rs`. Examples: `settings.open`, `calendar.fetch`,
  `media.selection`, `hover.decision`, `panic`.
- **Avoid:** log message, log line (fine in prose, but the domain term is event), trace point.

### Event Code

The stable `area.event` identifier carried by every diagnostic event. It is the interface a
log consumer greps for; renaming one is a breaking change for the harness and for support.

- **Code:** the `&'static str` first argument to `diag::event`, `crates/glance-core/src/diag.rs`;
  product-path codes are asserted in `crates/glance-core/tests/diag_events.rs`.
- **Avoid:** log tag, message id, event name (an event code is not free text).

### Private Value

A diagnostic field whose content is personal: a song title, file name, path or calendar title.
It is hashed by default and never passed to `.field()`.

- **Code:** `Event::private`, `short_hash` and `Value::Private`,
  `crates/glance-core/src/diag.rs`.
- **Avoid:** PII field, secret, redacted field (hashing is not redaction).

### Data Root

The one directory for every app-owned persistent path, derived from the bundle identity: config,
Shelf, Drop Cache and logs. Test identities get their own root.

- **Code:** `DataRoot`, `crates/glance-core/src/data_root.rs`; policy in
  [ADR 0004](docs/adr/0004-data-root-isolation.md).
- **Avoid:** app support dir, data directory, home.

### Away Run

A visible or real-cursor test run that requires the user to be away and has explicit,
chat-recorded user approval. Away runs are never auto-started and never use production data.

- **Code:** `scripts/vsession-away-bundle.sh`, the away token and `TIERS.md`; policy in ADR 0010 and the
  Mac safety rules in spec #88.
- **Avoid:** unattended run, real run (real-cursor is the tier name), visible run.

### Evidence

The raw records a certification is based on: gate logs, captures, `run.json` and hashes. Evidence
is stored outside the main tree (or under an ignored evidence root), with only recent runs kept.

- **Code:** `scripts/evidence_archive.py` (one run per harness run, newest three per tier);
  `scripts/vsession-calibration.py` (the certification record).
- **Location:** documented in [docs/evidence.md](docs/evidence.md); `tools/vsession/evidence/`
  was the legacy in-tree store and is removed.
- **Avoid:** proof, results, artifacts.

## Words that must stay qualified

These words have no bare meaning in Glance. Always use the qualified form.

| Bare word | Use instead |
|---|---|
| Session | Notch Session, Media Session, Settings Session, Focus Session, Test Session |
| Host | Test Host (the Mac running the harness), Window Host (the `NSWindow` owner), Media Host (the app publishing Now Playing) |
| Driver | Notch Driver (`NotchDriver`, the e2e seam), GPU Driver (AGX), Input Driver (the harness input path), Test Driver (the harness client) |
| Tier | Test Tier (headless/hidden/visible/real-cursor/real-display-perf) or Phase (Warm Dormant/Deep Dormant/Compact Pill/Expanded Notch) |
| Park | Enter Deep Dormant (release the surface/device) or GPU Drop (release the device while staying Warm Dormant) |
| State | The specific field: `NotchPhase`, `MediaSessionPhase`, `SettingsFocusPhase`, `AppConfig` |

## Related documents

- [Spec #88](https://github.com/heyimteee/glance/issues/88) — the renewal plan and the 16 user
  decisions.
- [docs/adr/](docs/adr/) — recorded decisions; ADR 0006–0011 were written with this glossary.
- [docs/regressions.md](docs/regressions.md) — the regression ledger and its test-tier
  vocabulary.
- [docs/audit/2026-12/](docs/audit/2026-12/) — the grand audit that produced this vocabulary.
