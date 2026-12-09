# Virtual input session (tools/vsession)

Production-grade background UI testing for Glance test builds: the app gets its own virtual
cursor, keyboard and focus while WindowServer focus, the real cursor and the user's apps are never
touched. Test builds only; hidden mode only while the user is present.

The original prototype and its measurements are preserved in `prototype/` (see
`prototype/EVIDENCE.md`). This directory is the in-repo rebuild; every design decision below is
either the recorded measurement or a new measurement noted in `docs/`/the session log.

## Layout

| Path | Purpose |
|---|---|
| `dylib/` | The injected library (`vpointer.dylib`), split into modules with headers |
| `dylib/src/vp_route.c` | **Pure routing model** (no AppKit/SkyLight); unit-tested on Linux and macOS |
| `dylib/tests/test_route.c` | Fixtures for every measured routing rule |
| `dylib/include/vp_*.h` | Module headers; `vp_route.h` is the pure contract |
| `ctl/` | `vsessionctl` Swift CLI: start/stop/input/route/cmd/capture/menu/observers |
| `scenario/` | Typed scenario runner: hidden-flow, reg027, reg076, menu-settings, settings-scroll, settings-size, shelf-hotkey, activation, preflight, chain |
| `canaries/activation/` | REG-155 scratch canary builder (old cooperative activation pattern) |
| `docs/PRIVATE_APIS.md` | Every SkyLight symbol, private selector, measured encoding, ivar, tag note, wallpaper assumption |
| `docs/ACTIVATION.md` | macOS 14+ cooperative activation sources and the exact virtual-focus model |
| `TIERS.md` | hidden / visible / real tier map and why drag/drop, global hotkeys, context menus and text stay real-tier |

The dylib modules: `vp_events` (filter/dequeue incl. the private `_nextEventMatchingEventMask:`
twin), `vp_route_ws` (real-system adapters), `vp_focus` (virtual focus + activation model),
`vp_tracking` (tracking-area emulation), `vp_hidden` (AppKit-level funnels, hidden enforcer and
hidden-mode `occlusionState` fidelity for REG-157), `vp_hotkey` (Carbon interpose + tagged hotkey
delivery, never claims the real chord), `vp_pasteboard` (private test pasteboard),
`vp_monitors` (global-monitor capture/feeding), `vp_status` (status-item capture and diagnostic menu action), `vp_ax` (in-process accessibility observer), `vp_capture`, `vp_commands` (FIFO + preflight),
`vp_manifest`, `vp_log` (structured JSON-lines), `vp_sky` (private symbols), `vp_install`.

## Build

On macOS (arm64):

```sh
tools/vsession/dylib/build.sh          # build/vpointer.dylib
tools/vsession/dylib/build.sh test     # pure routing tests (also runs on Linux)
tools/vsession/ctl/build.sh            # build/vsessionctl (+ dylib copy)
tools/vsession/scenario/build.sh       # build/vsession-scenario
```

The dylib is ad-hoc signed by the linker; the target must be an ad-hoc `.dev` test build. Never
build, launch or test `/Applications/Glance.app` or bundle id `com.heyimteee.glance`; the CLI
refuses both.

## Typed Settings seam

The dev/test build can serve the product↔harness `snapshot`/`act`/`wait` protocol (ADR 0010)
over a Unix socket. It is not in the shipped configuration: `glance-app`'s `harness` feature is
off by default and `scripts/bundle-macos.sh --harness` is refused with `--production`.

```sh
# Builds a "Glance Harness" dev bundle, opens Settings through the status menu, switches every
# page, resizes, closes and reopens; fails on any page-completeness, visibility or focus
# violation after each step.
scripts/vsession-settings-seam.sh

# Red proof: the deliberate faults drop or push a control past the page document; the run
# fails naming it instead of skipping it.
VSESSION_HARNESS_FAULT=drop-control:motion-speed scripts/vsession-settings-seam.sh
VSESSION_HARNESS_FAULT=off-document-control:motion-speed scripts/vsession-settings-seam.sh
```

The client is `scripts/vsession-harness.py`; the messages and the one invariant check live in
`crates/glance-core/src/harness.rs` and the live AppKit side in
`crates/glance-macos/src/settings_window/harness.rs`. Hidden-tier runs assert the same check
after every step of the existing gate-settings Settings scenario when that gate runs a
`--harness` build.

The Settings clipping repro is `scripts/vsession-settings-clipping-repro.sh` (seeded
open/switch/resize/close explorer; `VSESSION_REPRO_SEQUENCE=minimal` for the load-bearing
open/close sequence). It is red until #106; see `docs/settings-clipping-root-cause.md`.

## Content checks and the Settings matrix

Window captures are not certified by opacity alone. `vp_capture` records `coverage`, mean
`luminance` and luminance `stddev`; a Settings capture must be opaque *and* carry structure, so a
blank white or black window (coverage 1.0, stddev 0) fails `hidden_settings_captured`. The
`GLANCE_VCAPTUREBLANK=1` env substitutes that blank-opaque sample for the red proof:

```sh
tools/vsession/build/vsession-scenario hidden-flow --app <dev.app> \
    --activation-debug immediate --env GLANCE_VCAPTUREBLANK=1 \
    --expect-fail=hidden_settings_captured
```

The Settings interaction matrix is a real gate step, not a manual claim:
`scripts/settings-interaction-matrix.sh` injects `vpointer.dylib` and runs
`settings_interaction_live --scenario all` with a temporary `HOME`/data root, so every
deterministic scenario runs in its own process **below the wallpaper** with virtual focus. The
harness refuses to open a window without the dylib, and its hidden-gate guard samples the real
WindowServer frontmost app and on-screen window list before, during and after every step; any
test-owned on-screen window or activation of the test process fails the run. `pixels` and
`sidebar-live` stay explicit visible-tier runs (they need `GLANCE_SETTINGS_VISIBLE=1` and user
approval) because they move the window onto the display and measure screen pixels; `stress`
joins `all` only when `GLANCE_SETTINGS_STRESS_SECS` is set. `scripts/vsession-mac-gate.sh`
invokes the matrix after the typed seam.

## Session lifecycle

`start` validates the bundle, creates a fresh run directory with a temp `HOME`, `GLANCE_DATA_DIR`,
a **fresh copy of the dylib** (avoids a stale dyld path cache after a rebuild), launches the binary
directly with `DYLD_INSERT_LIBRARIES` (never through a SIP-protected launcher), waits for the
`installed` handshake and a first window, then runs `preflight`. A failed preflight stops the app.

Every run has `vp.jsonl` (structured JSON lines), `app.log`, `session.json`, `vp.cmd` (FIFO) and
`vpointer.dylib`; `vsessionctl stop` verifies the exact PID/path/start stamp before SIGTERM.

```sh
S=tools/vsession/build/vsession-scenario
$S hidden-flow --app <Glance.app> --activation-debug immediate
$S reg027 --app <fixed.app> --activation-debug immediate
$S reg027 --app <canary027.app> --activation-debug immediate --expect-fail=<target-check>
$S reg076 --app <fixed.app> --activation-debug immediate
$S reg076 --app <pre076.app> --activation-debug immediate --expect-fail=<target-check>
$S menu-settings --app <fixed.app> --activation-debug immediate
$S activation --app <fixed.app> --activation-debug immediate
$S activation --app <canary.app> --activation-debug immediate --expect-fail=<target-check>
```

`--activation-debug immediate` selects the product's old Immediate activation path (the REG-069
class). Without it the current nonactivating-panel design is exercised; the menu path still works.

## Safety invariants

- Hidden mode from the first instruction: windows live at `base + rank` (below every wallpaper
  layer); preflight proves every visible window is strictly below the lowest full-screen wallpaper
  layer and that WindowServer hands no sampled point over a test window to the test process.
- No display configuration, no real cursor warps, no real key/HID input, no production data, no
  production bundle id, no `/Applications`.
- Event isolation: untagged (real) mouse/key events are dropped; only the driver's tags are
  accepted. WindowServer focus never moves; `focusprobe` stays on Discord.
- Notch scenarios open Settings through hover→gear (a routed click on the expanded notch gear);
  `menu-settings` opens it through the real status-item path: AX-press the app-owned system menu
  extra, then inject a routed click on `Settings…`. The menu is visible only briefly and is not a
  test window. `vp_status`/`menu-action` remains a
  diagnostic command and is never used by a declared user path.
- `stop` only exact own PIDs, after identity checks. Scenarios stop the app even on a failed check.

## Measured deviations from the first prototype (re-measured, not guessed)

- **Mouse acceptance (measured):** SLSGetWindowTags `0x200` = ignore, `0x400` = accept, neither =
  per-pixel alpha (prototype 2,624/2,624 oracle). AppKit's `ignoresMouseEvents` is only the fallback
  when the tags are unavailable. For a per-pixel window, a WindowServer 1×1 capture is used; when
  the window is hidden below the wallpaper and that capture is nil, the app's own view cache is
  sampled (it works for Settings and the Rune panel). If neither source is measurable the route
  fails loudly (`pixel_unavailable`, no default-accept); it never assumes an opaque pixel.
- A below-wallpaper window is absent from `CGWindowListCopyWindowInfo(.optionOnScreenOnly)` in a
  background app (measured with a hidden probe at every level). Hidden-mode candidate collection
  therefore uses the app's visible windows, not the WindowServer on-screen list; preflight's
  hidden-leak check still proves WindowServer itself cannot route to them.
- Own-window capture falls back to the app's view cache when the WindowServer image API returns
  nil for a below-wallpaper window.
- The Settings window opened by the old Immediate path is `isVisible` and key in-process but not
  in WindowServer's on-screen list; in-process frames/state are the observer for it.

## Path guard

Every scenario declares the primitives it must exercise (`notch-hover`, `notch-gear-click`,
`status-item-press`, `routed-menu-item-click`, `routed-settings-click`, `keyboard`,
`activation-request`). The runner
fails with `declared_paths_exercised` if a required primitive was not actually used, so a direct
`menu-action`/AXPress cannot silently replace a real path. Direct actions are allowed only as an
explicitly labelled `setup_` step; the activation scenario uses `setup_direct_menu_action` because
its bug class is the activation request, not the menu path.

## Measured harness-fidelity rule

The dylib must not change product-visible notch behaviour. Two rebuild regressions were found by
comparing against the prototype on the same t84 binary:
1. **REG-157 (hidden-level occlusion):** hidden mode puts the panel below the wallpaper, so AppKit
   reports it occluded (`occlusionState` without `NSWindowOcclusionStateVisible`). Rune's draw gate
   stops after the show fade: the window frame grows to 680x220 while the regions freeze at the
   compact/early-spring band (`[[214.9,0,465,43]]` or `[[146,0,534,95]]`), the panel is blank and a
   click at the gear falls through. This is harness-only; a visible panel is not occluded.
   `vp_hidden` now overrides `occlusionState` for hidden sessions (`GLANCE_VOCCLUSION=0` reproduces
   the frozen spring). Scenarios wait only for the grow spring a real user sees, never 4.5 s for
   the product to become correct.
2. **Tracking on button events:** enter/exit on mouseDown/Up flipped Rune's `ignore` and dropped the
   Settings click. Tracking now updates on cursor motion only. Hover→gear opens Settings.

`scripts/vsession-hidden-consistency.sh` is the hidden all-vs-minimal self-check. It is **not**
fidelity: both runs share the hidden level. It runs in `scripts/vsession-mac-gate.sh`; preflight
also fails closed on any private-API mismatch.

`scripts/vsession-fidelity.py` is the fidelity guard: a VISIBLE minimal-hook reference (real
levels/occlusion) versus a HIDDEN full candidate. Explicit `--user-approved-away` is the gate;
`HIDIdleTime` is only the input-reset baseline, never a 600 s rule. It compares decisions, Rune
regions, geometry and timing (wake first-frame/content/settle, first expanded region, present
cadence, RSS). Hidden timing is reported and, if it differs, declared out of scope
for hidden and left to the visible/real tier; it is never silently accepted.

Hidden timing measured 2026-12-04 (override on): first frame/content ~106–109 ms, shell settle
~476–481 ms, ~96–103 fps presents (p50 ~9 ms); the earlier 1.47 s figure was full-region polling,
not first content. The visible reference must confirm the spring/region timing. Raw:
`hidden-timing-2026-12-04.txt` in the evidence archive documented in
[`docs/evidence.md`](../../docs/evidence.md).

`gear-click-right-after-wake` (REG-157) is the cold-first-hover guard: 6/6 with the override;
the dedicated override-off negative fails both target checks 3/3. The chain runner resets between scenarios; it catches state bleed
(the prototype's reg027-after-hidden-flow failure). `scripts/vsession-soak.sh` runs the 100-run
hidden soak (fresh matrices + chained) and, with `VSESSION_SOAK_MODE=chained`, the release-gate
10-chain soak-lite. The release path is `glance-gate prepare --for away` (hidden work) and
`glance-gate run --mode away` (30 s quiet, visible Settings, ten real-cursor rounds, oracle, peer
tie, visible fidelity, comparison, record and `--final --visible-only`). The fallback bundle is
`scripts/vsession-away-bundle.sh`; visible/real work is manual and requires
`--user-approved-away <token>`. The soak never activates or
focuses another app: it records the front app at the start as the baseline and compares
pid+bundle (not display strings). A change with HID input is user-attributed and recorded; a
change without HID input, or any test-build/peer activation, fails. Visible/real runs are
manual: they require `--user-approved-away <token>` and are never auto-started or queued.

Phase B: `settings-scroll` (fixed 9/9 ×3; REG-076 canary 8/9 ×3) routes a wheel to the page
shell and reads the real `NSScrollView` offset; after #92 the 720×620 default fits General, so the
fixed build also proves the shell has no scroll range. `settings-size` proves the default size and
that a user resize survives `reopen()`. `shelf-hotkey` (fixed 8/8 ×3; leak 7/8,
not-registered 6/8 ×3) interposes Carbon `RegisterEventHotKey` and stages a private pasteboard
item, never sending a real ⌘V. The release gate always runs the hidden gate + 10-chain soak-lite;
`--final --visible-only` runs the visible memory stages and proves the hidden tier with
`glance-gate proved`; plain `--final` still runs the hidden tier. The away run includes the
repo-owned peer
other-app activation and `other_front` tie comparison. Every ledger row carries a Tier;
`regression_guards.rs` enforces the vocabulary and the gate step.

## Deferred to an away window

Right-click/context menus (Settings/notch have no handler; the Shelf popup is real-tier), text
input/IME (no editable surface), and drag/drop are routed to the real tier (`TIERS.md`). The
visible oracle, real-cursor calibration and hidden-vs-visible perf/memory run only in the away
bundle; `--final` release certification requires the visible record. Hidden Settings memory is
measured every hidden run and reported as **deferred**, never as a pass: the hidden gate keeps
every `target7` line in `memory_deferred`, the comparison reports the offset with
`certified=false`, and only the visible calibration log certifies memory (ADR 0006 section 5;
method and paired measurements in `docs/HIDDEN-MEMORY.md`). The hidden gate, scroll, Shelf ⌘V and
100-run/10-chain soaks are certified now; the visible reference remains required before the
visible tier is trusted.
