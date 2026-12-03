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
| `scenario/` | Typed scenario runner: hidden-flow, reg027, reg076, menu-settings, activation, preflight, chain; `settings-scroll` is a probe (real-tier) |
| `canaries/activation/` | REG-155 scratch canary builder (old cooperative activation pattern) |
| `docs/PRIVATE_APIS.md` | Every SkyLight symbol, private selector, measured encoding, ivar, tag note, wallpaper assumption |
| `docs/ACTIVATION.md` | macOS 14+ cooperative activation sources and the exact virtual-focus model |
| `TIERS.md` | hidden / visible / real tier map and why drag/drop, global hotkeys, context menus and text stay real-tier |

The dylib modules: `vp_events` (filter/dequeue incl. the private `_nextEventMatchingEventMask:`
twin), `vp_route_ws` (real-system adapters), `vp_focus` (virtual focus + activation model),
`vp_tracking` (tracking-area emulation), `vp_hidden` (AppKit-level funnels, hidden enforcer and
hidden-mode `occlusionState` fidelity for REG-157),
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
$S reg027 --app <canary027.app> --activation-debug immediate --expect-fail
$S reg076 --app <fixed.app> --activation-debug immediate
$S reg076 --app <pre076.app> --activation-debug immediate --expect-fail
$S menu-settings --app <fixed.app> --activation-debug immediate
$S activation --app <fixed.app> --activation-debug immediate
$S activation --app <canary.app> --activation-debug immediate --expect-fail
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

- `SLSGetWindowTags` 0x200/0x400 are **not** a stable ignore switch on macOS 27: 0x200 appears on
  windows that accept the mouse; 0x400 changes with hover/animation. The adapter uses AppKit's
  `ignoresMouseEvents` and, for non-opaque windows, the rendered pixel alpha. Tag bits stay in the
  manifest as diagnostics.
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

`scripts/vsession-fidelity.sh` is the fidelity guard: a VISIBLE minimal-hook reference (real
levels/occlusion) versus a HIDDEN full candidate. It requires `HIDIdleTime > 600 s` and compares
decisions, Rune regions, geometry and timing (wake first-frame/content/settle, first expanded
region, present cadence, RSS). Hidden timing is reported and, if it differs, declared out of scope
for hidden and left to the visible/real tier; it is never silently accepted.

Hidden timing measured 2026-12-04 (override on): first frame/content ~106–109 ms, shell settle
~476–481 ms, ~96–103 fps presents (p50 ~9 ms); the earlier 1.47 s figure was full-region polling,
not first content. The visible reference must confirm the spring/region timing. Raw:
`evidence/hidden-timing-2026-12-04.txt`.

`gear-click-right-after-wake` (REG-157) is the cold-first-hover guard: 4/4 with the override,
2/4 with `GLANCE_VOCCLUSION=0`. The chain runner resets between scenarios; it catches state bleed
(the prototype's reg027-after-hidden-flow failure). `scripts/vsession-soak.sh` runs the 100-run
hidden soak (fresh matrices + chained). The away bundle is `scripts/vsession-away-bundle.sh`.

## Deferred to an away window

Visible-mode oracle, real-cursor calibration, drag/drop, global hotkeys, context menus, text
input/IME and hidden-vs-visible perf/memory are routed to the away bundle (`TIERS.md`). The
100-run hidden soak is `scripts/vsession-soak.sh`; the gear click remains certified in hidden
mode, and the visible reference is required before the visible tier is trusted.
