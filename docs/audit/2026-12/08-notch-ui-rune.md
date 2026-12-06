# 08 — Notch UI (Rune), Rune dependency, and the native-notch plan audit

Auditor scope: `crates/glance-ui/src/*`, `crates/glance-ui/tests/*.rs`, the Rune hosting and command wiring in `crates/glance-app/src/main.rs`, the Rune APIs Glance calls (local checkout `~/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765/`), workspace `Cargo.toml`, issues #63 #64 #65 #67 #68–#78, and the native compact media layer (`crates/glance-macos/src/media_time.rs`) as the native-UI precedent. Commit: `02629e6`.

## 0. Executive summary

Glance's notch is a **declarative Rune view tree over a retained GPU runtime** (`glance-ui`, 5,806 source lines) hosted by a **Rune overlay panel** whose only job is to draw one 680×220 transparent surface. The architecture is not "Rune for UI"; it is **two renderers in one window**: Rune draws the shell, artwork, text and most controls, while native Core Animation siblings draw the compact time/synth wing and the expanded seek row, and AppKit views owned by `glance-macos` draw the drop target, Quick Look, and Settings. The seam between the two is the most bug-dense part of the codebase: at least eight regressions (REG-001, 007, 008, 009, 010, 118, 122, 131, plus the adjacent #37 P1/P3 cluster) exist only because Rune layout and native layers must be kept pixel-identical by hand.

Rune's in-process Metal device is a **structural memory dead end** for a 25 MB utility. Each live device costs ~45–55 MB of AGX/IOGPU driver memory (issue #67), the hover path peaks at 124–133 MB, and the two ways to reduce it are both bad: keep the device and pay the pool at idle, or destroy it and re-parse Metal's archive on every reveal, which fragments malloc (#63, #64). At best the current architecture can be tuned to ~55–65 MB peak; the user's target is ~25–35 MB. The native Core Animation prototype (#65) reached 16.4 MB and 120 fps with zero dropped frames, and the native Settings rewrite already cut 114 MB to 26 MB.

But the v1.4.0 plan (#67, tickets #68–#78) has the wrong *shape*, not just an optimistic number. It estimates 5–7k "bare" native lines to replace a 5.8k-line declarative UI, yet its own Settings precedent is **10,793 lines for 3 pages and 16 controls (~670 lines per control)** with three layout systems, 278 `unsafe`, 87 `msg_send`, and 95 `Cell`/`RefCell` state cells. The notch has ~24 interactive controls, ~70 text nodes and a harder feature set (drag in/out, multi-select, context menus, Quick Look, a scrollable calendar, animated shell clipping). A parity-grade bare native notch is **8–12k lines**, not 5–7k, and it would leave two hand-wired native UIs (notch and Settings) with duplicated theme, layout, focus, hit-test and accessibility code — exactly the architecture that produced the Settings clipping bug.

The highest-leverage change is **not** "replace Rune with AppKit". It is: build **one small declarative native view foundation** — one `View` description, one layout model (Taffy or an equivalent flex engine), one animation model (CASpringAnimation with one spring conversion), one hit-test model derived from the same tree, one accessibility mapping, one token table — and use it for **both Settings and the notch**. The foundation is ~3.5–4.5k lines; the notch then becomes ~3–3.5k declarative lines, and Settings collapses from 10.8k to ~1.5k. That is the step change: delete 8–10k lines, remove whole bug classes, and make the memory win permanent.

### Top 10 findings

1. **P1 — Two renderers, one window.** Rune and native layers own adjacent pixels; the handoff (geometry callbacks, opacity `Live` flags, hide/show ordering) has produced at least ten regressions. `notch_shell.rs:254–563`, `music.rs:175–192`, REG-001/007/008/009/010/118/131.
2. **P1 — In-process Metal cannot meet the memory target.** 45–55 MB per device, 124–133 MB hover peak, 66 MB startup; keep-vs-recreate is a no-win trade (#63, #64, #67). The only fixes are native or out-of-process.
3. **P1 — The v1.4 plan is a second bare UI, not a foundation.** 5–7k is ~2× optimistic versus the Settings precedent and the 1,740-line native time layer; it defers accessibility to ticket #75 after all views exist, and leaves Settings hand-wired. #67/#68–#78.
4. **P1 — Settings is the existing proof of the bare-native failure mode.** 10,793 lines / 670 per control, 3 layout systems, 15 forced `layoutSubtreeIfNeeded`, 35 commits whose subject contains "fix", and the intermittent General-page clipping the user found. `settings_window.rs`, `settings_window/*`.
5. **P1 — Theme/contrast tokens are duplicated and already drifted.** `glance-ui` and `glance-core` disagree on dark tertiary ink (138 vs 143), light sage (59,116,81 vs 52,107,74) and light sand (138,100,40 vs 128,92,36), while `settings_window/theme.rs:3` claims an exact mirror. `theme.rs:145,150,151`; `contrast.rs:263,268,269`.
6. **P2 — Reduce Motion is ignored by Shelf and Calendar.** They call `motion_spec()` (non-reduced) at `shelf.rs:291,321,562,915` and `calendar_strip.rs:55`; only the shell and spectrum use `motion_spec_for`. REG-127 covers only those two paths.
7. **P2 — Accessibility is structurally available but unused.** Rune exposes roles, labels, focus and AccessKit; Glance sets 3 labels for ~18 press handlers and no roles. A VoiceOver user cannot name the transport buttons, tabs, tiles or calendar cells.
8. **P2 — Input is coupled to the draw path and is rectangular.** Hit regions are published from the last painted frame (`overlay_hits`, x0/y0/x1/y1); occlusion stops drawing and leaves stale regions (REG-157), and the concave shell is a bounding rectangle.
9. **P2 — 110 of 123 UI tests are Rune-runtime-bound.** They assert exact pixel rects, hit regions and `ElementInfo` fields; under native they cannot run. Without a headless layout model the migration loses its safety net.
10. **P2 — No notch UI observability.** One `diag::log` call (calendar) and an opt-in wake line; no bounded interaction log like `hover.log`, so a user report such as "the tab click did nothing" is undiagnosable. `notch_shell.rs:962,1380`; compare `crates/glance-app/src/hover_log.rs`.

**Single highest-leverage change:** replace Rune with a **shared declarative native view foundation**, not with per-view AppKit. Prove it on Settings rows/pages first (lower risk, 10.8k lines at stake), then port the notch shell, compact, Home and Shelf onto it. Keep the `GLANCE_NOTCH` flag and ship every stage.

---

## 1. Map of the area

### 1.1 Files and responsibilities

| File | Lines | Responsibility |
|---|---:|---|
| `crates/glance-ui/src/notch_shell.rs` | 1,921 | State adapter between `NotchMachine` and Rune; timers; shell presentation; native media-time/compact handoff; command sink; root `view`, tabs, header; scene hooks. |
| `crates/glance-ui/src/music.rs` | 1,016 | Compact music pill and expanded player; `MusicLiveVisuals` (`Pixels` artwork, `Live` spectrum/seek, `LiveText` times); scrub drag. |
| `crates/glance-ui/src/shelf.rs` | 1,106 | AirDrop column, Shelf tray, tiles, paging, multi-select, drag-out, context menu, drop hooks, `ShelfTrayMetrics` hit test. |
| `crates/glance-ui/src/calendar_strip.rs` | 702 | Week strip, day cells, agenda list, access states, reminder toggles. |
| `crates/glance-ui/src/theme.rs` | 407 | Monochrome palette, notch palette, typography, native media-time style data, linear↔sRGB conversion. |
| `crates/glance-ui/src/icons.rs` | 350 | ~30 SVG icons; cached `Pixels` rasters in the image atlas; notch shoulder shapes. |
| `crates/glance-ui/src/battery.rs` | 201 | Compact alert pill and expanded header battery readout. |
| `crates/glance-ui/src/hotkey.rs` | 67 | Rune runtime adapter for the hover-scoped Cmd+V shortcut. |
| `crates/glance-ui/src/contrast.rs` | 25 | Rune `Color` → sRGB and WCAG ratio seam; pure tests use it. |
| `crates/glance-ui/src/lib.rs` | 11 | Module list; `#![forbid(unsafe_code)]`. |
| **source total** | **5,806** | |
| `crates/glance-ui/tests/*.rs` | 9,383 | 123 integration tests, 110 of which construct `rune::Runtime`. |

External pieces that matter:

| Piece | Lines | Role |
|---|---:|---|
| `crates/glance-app/src/main.rs` | 7,279 | Builds the Rune `App`/`OverlaySpec`, scene table (40 scenes), command sink, hotkey backend, Settings slot, hover monitor, native drop/media install. |
| `crates/glance-macos/src/media_time.rs` | 1,740 | Native Core Animation sibling for the compact time/synth wing and expanded seek row. |
| `crates/glance-macos/src/settings_window*` | 10,793 | Native AppKit Settings: 3 pages, 16 controls. |
| `crates/glance-macos/src/drop.rs` | 833 | Native drag destination over the Rune panel. |
| `crates/glance-macos/src/hover.rs` | 614 | Passive global edge monitor; already native. |
| Rune checkout | 985,131 | UI framework, runtime, renderer, text, layout, motion, macOS overlay host. |

### 1.2 The real control flow

All of this runs on the macOS main thread. There is no render thread today (Rune `ARCHITECTURE.md:61`).

```
AppKit NSEvent / CFRunLoopTimer / hover monitor / media / calendar / battery
        │
        ▼
glance-app::main  raw_sink(PlatformCommand)  ──────────────► AppKit (panel, keys, tray, share)
        ▲                                                    │
        │                                                    ▼
        │                                      rune::OverlayHandle<NotchShellState>
        │                                          .update(|state,tx| dispatch)
        │                                                    │
        │                                          NotchShellState::dispatch
        │                                                    │
        │                                          NotchMachine::handle(event)
        │                                            → Effects<PlatformCommand>
        │                                                    │
        │                                          apply_effects → command_sink
        │                                          schedule timers via tx.wake_at
        ▼
Rune runtime frame: poll → view(state) → El tree → commit/Taffy layout → paint
        │                                   │
        │                                   ├─ memo subtrees (battery/music/calendar/shelf)
        │                                   ├─ Live/LiveText GPU uniform updates (no commit)
        │                                   └─ on_layout_tx → native media geometry
        ▼
Metal draw (one uber-quad pass) ──► CAMetalLayer / NSPanel
        │
        └─ native siblings above the Rune layer:
             media_time.rs  (compact wing, expanded seek row; hitTest:nil)
             drop.rs        (transparent NSView; hitTest only during drag)
```

State lives in four places:

1. **Core machines** (`NotchMachine`, `MediaState`, `CalendarState`, `ShelfState`, `ShareState`, `BatteryState`, `DropState`) — authoritative, pure, revision counters.
2. **`NotchShellState`** — 35 fields of adapter/timer/native-handoff state.
3. **`MusicLiveVisuals`** — GPU handles plus native-ownership opacity flags and scrub state.
4. **Native AppKit/Core Animation objects** — `media_time.rs` ivars, Settings session/controller, drop view counters.

The view is **immediate-mode declaration over a retained runtime**: `view()` returns a fresh `El` tree on commits; Rune reconciles it into retained nodes; `memo` skips clean subtrees; `Live`/`LiveText` change GPU values without rebuilding; springs and presence advance between commits. The shell is one rectangular clip over a fixed expanded body, not a per-node layout animation (`notch_shell.rs:1618–1622, 1748–1789`).

### 1.3 How the UI is hosted

`crates/glance-app/src/main.rs:718–1133` defines two `AppSpec`s: `notch_app_spec` (headless scenes/tests, 40 scenes) and `native_root_app_spec` (a windowless root). The live app creates a native root `App<()>`, attaches one `OverlaySpec` named "Glance Notch" at the top edge (`main.rs:2280–2316`), and drives it through `overlay.update(...)`. Settings never creates a Rune host or Metal device (`main.rs:7253–7256`).

`OverlayOptions` is the contract with Rune: `KeyPolicy::Explicit`, `OverlayInput::None` at rest, `release_gpu_when_hidden()`, `prewarm` during the hover delay, `poll` and `on_key` hooks. `attach_native_notch_overlay` also installs the native drop target and media-time layer on every panel creation (`main.rs:2320–2339`).

---

## 2. Findings

### 08-F1 — Two renderers own one window; the handoff is the bug factory

**Severity: P1.** The compact pill is split: Rune draws the shell, artwork, title/artist and fallback; native Core Animation draws the elapsed/duration and synth bars, and is hidden by setting a Rune `Live` opacity to 0. The expanded seek row is the same pattern: Rune draws a fallback seek bar, native `CATextLayer`/`CALayer` draws the real one, and the native layer hides during a drag so Rune's 120 Hz `Live` preview can take over. Ownership is decided by a chain of booleans and geometry callbacks:

- `native_media_time_visible` (`notch_shell.rs:254–262`) requires expanded + Home + track + presentation settled + not scrubbing.
- `native_compact_media_visible` (`notch_shell.rs:300–307`) requires a sink + compact + no battery alert + not auto-hidden + presentation idle + track.
- `refresh_native_media_time` (`notch_shell.rs:415–476`) and `refresh_native_compact_media_time` (`485–537`) push `MediaTimeUpdate::Show`/`ShowCompact`/`Hide`.
- `MusicLiveVisuals::set_native_seek_visible` / `set_native_compact_visible` (`music.rs:176–192`) flip the fallback opacity.
- `on_layout_tx` (`music.rs:571–573, 609–611, 631–633, 779–781, 836–838`) mirrors Rune's laid-out rects into `MediaTimeGeometry`.
- `await_compact_layout` (`notch_shell.rs:544–558`) handles the "native owns it but Rune has not laid it out yet" state.

**Evidence (READ):** the code above. **Known bugs in this class (READ):** REG-001 compact time froze and synth stopped while not hovered; REG-007 per-mode native style cache leaked fonts/colours across modes; REG-008 compact time left-aligned and paused bars not dimmed; REG-009 wrong label animation on rate change, same-second seek, minute/hour rollover, unknown→known, Reduce Motion and appearance change; REG-010 hour-long labels overlapped or clipped; REG-118 native row placed on an unflipped parent; REG-131 `clear_media_time_overlay` was documented but never called. Issue #54 is the feature; issue #37 is the fix cluster.

**Root design cause:** there are two independent layout and paint systems for the same visual region. Neither is authoritative: Rune is authoritative for geometry, native is authoritative for pixels and its own timer, and the bridge is a set of manually ordered flags. This is a hand-maintained invariant with ~10 sync points.

**Blast radius:** compact music and expanded music (the product's core live activity), plus the release gate's "compact-playing" stage, plus the media-time live tests (`glance-macos/tests/media_time_overlay_live.rs`, 593 lines). Every future media feature (queue, lyrics, chapters) inherits the split.

**Target design:** one renderer owns the whole pixel. Either a fully native compact/seek layer (not a sibling overlay) or a fully Rune one. If Rune is retained, the native sibling must be deleted and the 1 Hz label must be drawn by Rune with a commit that does not wake the GPU (not currently possible without a frame), or the whole media surface must be native. No third option.

**Estimated effect:** deleting the handoff removes `MusicLiveVisuals`' four ownership flags (`native_*`, `seek_visual_opacity`, `compact_left_opacity`), ~150 lines of refresh/await logic in `notch_shell.rs`, 5 `on_layout_tx` callbacks and the two native style structs' cross-module contract: ~300–400 lines, and at least the REG-001/007/008/009/010/118/131 class. Migration risk: high if done as a big-bang; low if behind a flag with the existing live tests.

**How to verify:** a "one owner" assertion: for every visible compact/expanded media frame, exactly one of the Rune fallback or native layer is visible; a headless test that drives the clock through rate/seek/rollover/reduce-motion cases and asserts one visible writer; live screenshots at settle for compact and expanded in light/dark.

---

### 08-F2 — In-process Metal is a structural memory dead end

**Severity: P1.** This is the reason the native plan exists, and it is correct on the core fact. The current architecture cannot simultaneously satisfy "low idle memory" and "no long-session fragmentation":

- Each live Metal device costs **45–55 MB** of private AGX/IOGPU driver memory (`Owned physical footprint (unmapped) (graphics)`) while Rune draws (#67, READ). It is reclaimable only after drawing stops.
- The v1.3.2 certified hover peaks are **124–133 MB**; expanded settles at 28–38 MB; startup high-water **66.58 MB** (brief; README v1.3.2).
- Keeping the device alive makes idle compact ~40–50 MB (the user's #64 report). Destroying it 3 s after collapse (#63) frees the pool but recreates the device and re-parses Metal's binary archive (~23k allocations) on each reveal; #64 attributes the long-session floor and drift to that churn. The #63 fix got compact 18.70 → 14.81 MB and pool 26 → 0 MB, but the next reveal pays the recreate again.
- Rune's own fork commit `438b82f6` "scale spare layer targets to the window and size atlas pages to their rows" reduced some overhead, but cannot remove the driver pool.

**Evidence (READ):** issue #63 body; #64 body; #67 problem statement; `README.md:56–64`; `crates/glance-macos/src/media_time.rs:1–21` ("a 1 Hz full Rune/Metal frame makes Apple Silicon's AGX/compositor pool dirty and has been measured at ~135 MB"); `docs/settings-redesign-status.md` v1.3.3 final gate (expanded 34.16, peak 109.70 MB).

**Important correction (READ):** #67 also claims "a ~50 MB settled floor in long sessions" from #64. The v1.3.3 20-minute soak in `docs/settings-redesign-status.md:46–50` reports **settled 21.02 MB, drift −3.33 MB, max 47.88 MB, owned graphics ≤3.86 MB**. The floor claim is v1.3.0-era and may no longer hold after #63 and Rune's memory fixes. The remaining hard problem is the **draw-time pool and hover/startup peak**, not necessarily a permanent floor. This matters for the cost/benefit: native still wins on peak and startup, but the "flat long-session" benefit may already be mostly delivered.

**Root design cause:** a GPU renderer whose driver pool is charged to the app process, in a product whose value proposition is a 20 MB always-on utility. The unit of cost is the device, not the frame, and the app creates/destroys it around a 100 ms hover.

**Blast radius:** every phase (compact, expanded, hover), startup, long-session soak, Settings if it shared the device (it does not), and the release gate's memory ceilings. It also drives the `GpuRelease` timer, prewarm, panel recreation, occlusion priming (`REG-157`) and the "released open" latency path.

**Target design:** no in-process GPU device for the notch. Native Core Animation layers (window-server composited) or an out-of-process renderer. If Rune is kept as an interim, pin the device for the whole app lifetime and accept ~55–65 MB peak; do **not** keep recreating it, because that trades a visible pool for invisible fragmentation.

**Estimated effect:** native prototype 16.4 MB peak (#65); realistic full-notch 22–32 MB; startup ~16–20 MB; no AGX. A native Settings already at 26 MB confirms the category. Migration risk: medium (visual parity), but the memory outcome is the best-evidenced part of the plan.

**How to verify:** `footprint` per stage asserts `graphics == 0`; startup high-water ≤25 MB; 20-minute soak settled ≤25 MB, drift <2 MB; hover peak ≤35 MB; 120 fps grow with 0 dropped over ≥10 cycles; compare against v1.3.3 captures.

---

### 08-F3 — The v1.4.0 plan is a second bare UI, not a foundation; 5–7k is optimistic by ~2×

**Severity: P1.** Issue #67 says "Estimated size: 5–7k lines of Rust replacing ~5.5k lines of Rune UI". The estimate is not grounded in this repo's own native-UI data:

- The native media-time layer is **1,740 lines** to draw a ~253×14 pt row and a ~100×13 pt compact wing, plus **593 lines** of live tests. It has 12 commits, 6 of them fixes (REG-007/008/009/010/118/131). That is ~1.7k lines for roughly 1/20th of the notch's visual surface.
- Settings is **10,793 lines** for 3 pages and 16 controls, ~670 lines/control, with 35 commits whose subject contains "fix".
- The notch has **~24 interactive controls** (18 `.on_press_tx`, 1 drag, 2 drop zones, 1 hover, 1 window-wide press, 1 secondary press) and **~70 text nodes** (`grep -ro` counts). At 60–100 lines per native control/behavior and 8–15 per text node, the content alone is 2.5–3.5k; the shell/overlay/focus/a11y/scroll/drag code adds 2–4k.
- The prototype (#65) covered the shell and the **Now tab only**: artwork, title/artist, seek, transport, calendar strip. It did not cover Shelf drag in/out, multi-select, context menus, Quick Look, text tiles, pagination, calendar scrolling, or accessibility. Its 16.4 MB proves the memory hypothesis, not the complexity estimate.

**Evidence (READ/MEASURED):** #67 body; #65 body; `wc -l crates/glance-macos/src/media_time.rs` = 1,740; `wc -l crates/glance-macos/src/settings_window*` = 10,793; `grep -ro` counts; `git log --oneline -- crates/glance-macos/src/media_time.rs` = 12 commits, 6 fixes; #67 ticket list #68–#78.

**Root design cause:** the plan is organized by **surface** ("shell", "compact", "music card", "calendar strip", "Shelf", "tabs"), so each ticket naturally produces its own AppKit view code. There is no foundation ticket. Accessibility is ticket #75, after every view exists, which is the classic bolt-on order. The plan is a renderer swap, not an architecture change.

**Blast radius:** the whole v1.4 migration; the estimate drives the schedule and the user's expectations; a 2× overrun after Rune has been deleted leaves no rollback except the tag.

**Target design:** insert a foundation phase before #69 and rewrite #69/#71–#75 as **declarative models** on that foundation. Keep #68 (runtime) and #76 (gate) as-is; add "one layout, one animation, one hit test, one a11y tree" acceptance criteria to every UI ticket.

**Estimated effect:** bare parity 8–12k lines and 5–8 weeks; foundation + notch 6.5–8k lines and 8–12 weeks, but Settings drops 9k lines and the next feature is cheap. The foundation is the difference between "we replaced a framework with 7k lines of AppKit" and "we removed a class of bugs".

**How to verify:** a line-count and per-control budget in each ticket; a design review that rejects any new `NSView` subclass that is not a foundation primitive; a screenshot/a11y audit per ticket (already planned).

---

### 08-F4 — Settings is the existing proof that bare AppKit at this scale produces the user's bug class

**Severity: P1.** The user's precipitating bug — the General page clipped after "Deep Dormant Timeout", leaving ~40% empty — is not a one-off. Settings is the same "bare native" architecture #67 proposes for the notch:

- 10,793 lines / 16 controls = ~670 lines per control.
- 278 `unsafe`, 87 `msg_send`, 95 `Cell`/`RefCell` state cells (brief, MEASURED by the lead; my count confirms 258 `unsafe` and 61 state cells in the two largest files alone).
- Three layout systems: manual frames, autoresizing masks, Auto Layout; ~15 forced `layoutSubtreeIfNeeded`.
- Each control is wired in ~6 places: create, `set_identifier`, `setting_row` label (strings written twice), `focus_chain.push`, a `rule` divider, plus the selector callback and config write.
- A comment at `settings_window.rs:3466` admits staged layout "can leave the window at the content view's fitting height"; the size is re-pinned only on first show.
- 35 commits mention "fix" for Settings.

**Evidence (READ/MEASURED):** brief §3; `settings_window.rs`/`pages.rs`/`views.rs`; `grep -c` above; `git log --format='%h %s' -- crates/glance-macos/src/settings_window* | grep -ic fix` = 35.

**Root design cause:** every control is a bespoke object graph with its own layout, focus, label, identifier, theme registration and callback. There is a `SettingsModel` + presentation layer in core (1,421 lines, pure and tested), but no declarative **view** layer connecting it to AppKit. The logic is data; the view is hand-built.

**Blast radius:** Settings, and by analogy the proposed native notch. The bug class is "the view and the model disagree about what exists / where it is / what it is called", which is exactly what a declarative tree prevents.

**Target design:** see §7. Settings should be a `Page { header, sections: [Section { rows: [Row { label, help, control }] }] }` description; row order derives the focus chain, the key derives the identifier, the label lives once, and the control adapter is shared. That is ~1.5k lines, not 10.8k.

**Estimated effect:** −8 to −9k lines in Settings, and the same foundation then carries the notch. Migration risk: medium (Settings timing ceilings), but Settings is a lower-risk proving ground than the notch because it has no 120 Hz motion or drag; do it first.

**How to verify:** a Settings page defined as data renders identically; `settings_interaction --scenario all` + the 20-run real-input suite stay green; no `set_identifier` calls outside the foundation; focus order asserted from the row list.

---

### 08-F5 — The theme/contrast token set is duplicated and already drifted

**Severity: P1.** There are three palettes and they do not agree:

| Token | `glance-ui::theme` | `glance-core::contrast::Palette` | Drift |
|---|---|---|---|
| dark `ink_tertiary` | 138,138,138 (`theme.rs:145`) | 143,143,143 (`contrast.rs:263`) | 5/255 |
| light `status_sage` | 59,116,81 (`theme.rs:123`) | 52,107,74 (`contrast.rs:241`) | visible |
| light `status_sand` | 138,100,40 (`theme.rs:124`) | 128,92,36 (`contrast.rs:242`) | visible |
| dark `ink_tertiary` (notch) | 126,126,126 (`theme.rs:269`) | — | third value |
| `MediaTimeStyle` defaults | shipping 2.0/6.0/1.0 (`theme.rs:366–368`) | default 3.0/8.0/1.5 (`media_time.rs:112–116`) | stale |

`crates/glance-macos/src/settings_window/theme.rs:1–4` says: "The tokens mirror `glance-ui`'s Monochrome Studio palette exactly; the audited native prototype is the design source of truth." They do not mirror exactly. The Settings palette is the core one; the notch uses the UI one; the native media layer gets a third copy through `MediaTimeStyle`/`CompactMediaTimeStyle`.

**Evidence (READ):** the lines above; `rg "ink_tertiary|status_sage|status_sand"` in both files; `theme.rs:356–386`; `media_time.rs:108–128`.

**Bug class:** a restyle or accessibility fix changes one palette and leaves another; contrast audits pass on the wrong values; native and Rune pixels differ subtly. This is the same "labels written twice" class as Settings, one level up.

**Root design cause:** the theme lives in the UI crate because it is expressed in Rune `Color`, so core and native cannot import it and copied it. The `MediaTimeStyle` seam is good in principle (plain data across the boundary) but its defaults and doc values are a second copy.

**Blast radius:** every notch surface, Settings, native compact/seek, contrast tests (`glance-ui/tests/contrast.rs` 628 lines, `glance-core/tests/contrast.rs`), and any future light/dark or accessibility-contrast work. Icons are a third duplication: `glance-ui/src/icons.rs` hand-draws ~30 SVG paths, while Settings uses SF Symbols (`settings_window/views.rs:467, 591, 2330`); there is no shared icon table, so the same "settings gear", "share", "lock" and "music note" exist in two visual languages.

**Target design:** one token table in `glance-core` as plain sRGB (`Rgb`/`Srgba`), with semantic roles and alpha constants; `glance-ui` and `glance-macos` both convert from it. Delete `glance-ui::theme::Palette` and `settings_window::theme::Palette` re-export; keep only conversion helpers. `MediaTimeStyle` takes colors from the same table at the call site, and its `Default` is removed or derives from the table. Add one `Icon` table (name → path or SF Symbol name) shared by both renderers.

**Estimated effect:** one source of truth; ~200 lines deleted; removes a whole drift class. Migration risk: low (mechanical, test-covered by contrast suites).

**How to verify:** a single `glance_core::palette::TOKENS` array; a test that every renderer's resolved color equals the token; snapshot diff of light/dark Settings and notch.

---

### 08-F6 — Reduce Motion is only applied on 3 of 8 animation paths

**Severity: P2.** `NotchShellState::motion_spec_for(reduced)` is the correct resolver (`notch_shell.rs:221–223`), and the shell/presentation use it (`notch_shell.rs:1056, 1288, 1567`). The compact spectrum uses it (`music.rs:570`). But:

- `shelf.rs:291` (AirDrop memo), `321` (Shelf view), `562` (tray), `915` (tile) all call `state.motion_spec()`, i.e. the **non-reduced** spec. So `drop_zone` (`shelf.rs:496, 606`) and `shelf_card` (`shelf.rs:991`) animate normally under Reduce Motion.
- `calendar_strip.rs:55` calls `state.motion_spec()`, so `calendar_selection` (`calendar_strip.rs:475`) animates normally.
- No test sets Reduce Motion in `shelf_ui.rs` or `calendar_strip.rs`; only `music.rs` and `notch_presentation.rs` do. REG-127's guard covers the shell and spectrum, not these.

**Evidence (READ/MEASURED):** grep output above; test grep.

**Bug class:** an accessibility preference silently ignored on two screens. A user who turns on Reduce Motion still gets scaling/moving Shelf cards and calendar selection; the system setting is not honored consistently.

**Root design cause:** motion resolution is a convention ("call `motion_spec_for`") rather than a type. `motion_spec()` is public and looks correct at the call site; nothing forces the reduced variant.

**Blast radius:** Shelf and Calendar, plus any future view that copies the existing pattern. It also undermines the claim in `motion.rs:1–7` that every surface reads one motion language.

**Target design:** remove `NotchShellState::motion_spec()` from the view-facing API; pass a `Motion` value resolved once per frame through the view context (`cx.motion()`), so a view cannot get the unreduced spec. Or make `motion_spec()` return the resolved spec and rename the raw one `motion_spec_unreduced` for tests. Add Reduce Motion cases to the Shelf/Calendar tests.

**Estimated effect:** ~5 call-site edits; removes a P2 accessibility bug and a class. Migration risk: none.

**How to verify:** a test that sets Reduce Motion, builds Shelf/Calendar, and asserts every presented spring is `Spring::NONE` or the 0.12 s feedback; a grep guard that `motion_spec()` is not called from view code.

---

### 08-F7 — Accessibility is structurally available but unused

**Severity: P2.** Rune has a real accessibility model: `El::role`, `label`, `labelled_by`, `focusable`, `on_a11y_action`, `AccessKit` adapter on overlays (`crates/rune/src/el/a11y.rs`, `overlay/surface.rs:155–158`). Glance uses almost none of it:

- Only 3 `.label(...)` calls in the whole UI: AirDrop slot (`shelf.rs:489`), Settings gear (`notch_shell.rs:1833`), compact inner source (`music.rs:645`).
- No `.role(...)`, no `.focusable(...)`, no focus chain in the notch.
- 18 press handlers, 1 drag, 1 secondary press; all are anonymous rectangles to VoiceOver. The transport buttons are icons only (`music.rs:844–916`), the tab slots are text plus an underline (`notch_shell.rs:1698–1746`), the calendar day cells are text (`calendar_strip.rs:407–483`), the Shelf tiles are a preview plus two text lines (`shelf.rs:914–1106`).
- The native Settings has no custom accessibility wiring: stock `NSButton`/`NSSlider`/`NSSegmentedControl` get AppKit defaults, but the custom `ToggleView`, `Bar`, `Chip` and `NotchPreview` views (`settings_window/views.rs`) expose no role/label/action. Grep found only `accessibilityDescription` for symbol images and `accessibilityDisplayShouldReduceMotion`.
- The notch has **no keyboard focus chain at all**: `view` handles Escape/Cmd+V/Space/Delete globally, but no Tab traversal, no focus ring and no focused state for the 18 press handlers. Only Settings builds a focus chain, and it does so by hand (`settings_window.rs:3074–3082, 3372–3378`).

**Evidence (READ):** the code above; Rune a11y API; grep for `role|label|focusable`.

**Bug class:** the app is unusable with VoiceOver for the core notch interactions; #67 user story 12 claims accessibility, and ticket #75 is the only a11y ticket, scheduled after every view exists. In a bare native port, each control would need its own `NSAccessibilityElement`/role/label/action wiring, which is exactly the per-control cost that made Settings 670 lines/control.

**Root design cause:** accessibility is an afterthought in the view declarations: the `El` builder supports it, but the code never sets it. There is no `Button`/`Tab`/`Tile` primitive that would force a label and role.

**Blast radius:** every interactive surface; also the web/automation mirror if Glance ever exposes one. It is a product/compliance risk, not a crash.

**Target design:** the foundation's `View` has `role`, `label`, `value`, `focus_order` as required fields for interactive kinds, and the backend emits the OS a11y tree from the same description. Adding a control without a label becomes a compile/test error. For the current Rune path, a short-term patch can add roles/labels to the 24 controls (~100 lines) and get most of the benefit before any rewrite.

**Estimated effect:** ~100 lines now; structural later. Migration risk: low.

**How to verify:** an a11y-tree snapshot test asserting every interactive node has a role and non-empty label; a VoiceOver live pass on compact, Home, Calendar and Shelf; `AccessKit` tree dump in headless.

---

### 08-F8 — Input is published from the draw path, rectangular, and can go stale

**Severity: P2.** The overlay uses `OverlayInput::Regions` when visible; the only `.hit()` element is `KEY_NOTCH_SILHOUETTE` (`notch_shell.rs:1653–1673`). Rune publishes `overlay_hits` during paint (`crates/rune/src/runtime/input/hit.rs:84`), as `(x0,y0,x1,y1)` rectangles (`pointer.rs:633`). Consequences:

- The compact pill's concave shoulders and the expanded shell's 24 pt bottom corners are **not** part of the shape; the hit region is the bounding rectangle. Clicks in the transparent shoulder/corner pixels are consumed by Glance instead of passing through. The tests even treat the region as `[x,y,w,h]` (`notch_shell.rs` test line 147/226) while Rune documents `x0,y0,x1,y1` — a latent test/API confusion.
- REG-157: in the hidden virtual session, AppKit reported the panel occluded, Rune stopped drawing, the draw path stopped publishing regions, the panel stayed at compact/early-spring regions, and a click at the gear fell through to the app underneath. This is a **structural coupling of input to painting**: if the window server decides not to draw, input dies.
- REG-021: idle compact polled at 120 Hz through Regions until the passive monitor was used; REG-022: disabling input entirely made the pill click-through. The state machine around "armed/regions/none" is already delicate.

**Evidence (READ):** the code above; Rune `pointer.rs:633`; REG-157/021/022.

**Bug class:** clicks that fall through or are swallowed depending on draw state, occlusion, VM/harness window level, or shape corners. It is the same class as the Settings click-forwarding bugs.

**Root design cause:** input regions are a paint by-product, and they are rectangles, not the drawn shape. A view hierarchy's `hitTest:` is independent of whether the view drew and can test the exact path.

**Blast radius:** hover/click/gear/esc, the virtual-session harness (REG-156/157), click-through behavior around the notch, multi-display.

**Target design:** the foundation derives hit testing from the same `View` tree and shape (`hit_test(point) -> Key`), independent of paint; the shell is a rounded/concave `Shape` with a real `contains`. Keep the passive edge monitor as the idle path. On the current Rune path, at minimum publish regions from the state machine, not the draw path, and split the shoulder shapes out of the bounding box.

**Estimated effect:** removes the "click died because it didn't draw" class; path-accurate click-through; ~100–200 lines in the foundation. Migration risk: medium (harness expectations).

**How to verify:** a headless hit-test matrix over the shell shape (inside, shoulder notch, rounded corner, outside); a live occlusion test (REG-157 scenario) with clicks at the gear; a test that hit regions exist even when a frame is skipped.

---

### 08-F9 — 110 of 123 UI tests are Rune-runtime-bound; native migration loses the safety net

**Severity: P2.** The 15 test files and 9,383 lines assert four kinds of things:

| Kind | Files | What it asserts | Survives native? |
|---|---|---|---|
| Pure tokens/math | `theme.rs` (11), `contrast.rs` (2) | palette validity, WCAG, harmonization, typography | Yes, with type swaps |
| Exact layout rects | `monochrome_layout.rs` (5), parts of `music.rs`, `shelf_ui.rs`, `calendar_strip.rs` | `[x,y,w,h]` to 0.5 pt, containment, pitch, gutters | Only with a headless layout model; otherwise delete/rewrite |
| Runtime/behavior | `notch_shell.rs` (7), `notch_presentation.rs` (11), `tab_nav.rs` (4), `shelf_ui.rs` (21), `music.rs` (29), `calendar_strip.rs` (12), `wake.rs` (6), `airdrop_ui.rs` (3), `battery_ui.rs` (3), `motion_speed.rs` (3), `overlay_grow.rs` (3), `tray_and_config_shell.rs` (3) | command dispatch, phase changes, timers, hit regions, opacity, element keys, text | Behavior can move to a headless `UiModel` + command log; Rune-specific assertions (presented/hit_regions/elements) cannot |
| Source-string guards | `theme.rs` (`include_str!`, banned tokens) | source text does not contain `linear_gradient`, etc. | Rewrite or delete; source-string tests are brittle |

Counts: 123 tests; 110 construct a `rune::Runtime` (or use `presented`/`elements`/`hit_regions`); 13 are pure (`theme` 11 + `contrast` 2).

**Evidence (MEASURED):** `grep -c '^#\[test\]'` per file; `grep -o 'Runtime::new|presented(|hit_regions|elements()'`; `theme.rs:429–473` uses `include_str!` and asserts banned substrings.

**Bug class:** not a product bug, but a **migration risk**: the tests that currently catch the exact layout/hit/handoff regressions are the ones that cannot run after the renderer changes. Without a headless layout model, the rewrite is tested only by live screenshots and the gate, which is slower and less deterministic.

**Root design cause:** the tests were written against Rune's `Runtime`, which is also the product's renderer. There is no renderer-free UI model to test.

**Blast radius:** the whole v1.4 migration; also future UI changes (the tests are the regression ledger's executable half).

**Target design:** a pure `UiTree` + `LayoutEngine` + `StyleResolver` + `A11yTree` in the foundation, with the backend only consuming a `Vec<DrawOp>`/`Vec<Frame>`. The existing tests' *intent* (rects, containment, commands, phase, timer deadlines) ports to that model; pixel/hit assertions become `tree.layout(key)`. Keep a small set of native screenshot/live tests for the backend.

**Estimated effect:** ~70% of the 123 tests can be ported with mechanical changes; ~30% (Rune internals) are replaced by foundation tests. Without the model, ~90% are lost. Migration risk: high if skipped.

**How to verify:** the foundation has its own headless tests before any product use; a "test parity" checklist maps every deleted Rune test to a foundation or live test.

---

### 08-F10 — No observability for notch UI; the Settings diagnosis gap is repeated

**Severity: P2.** `glance-ui` logs exactly one event: a `diag::log("calendar", ...)` on calendar enable/access/auth/update (`notch_shell.rs:941–972`). The wake trace prints only when `GLANCE_WAKE_TRACE` is set (`notch_shell.rs:1377–1381`). There is no record of:

- hover enter/leave/cancel/expand/collapse reasons,
- tab changes,
- Shelf selection/drag/drop/share outcomes,
- native media handoff decisions,
- hit-region publication or click routing.

By contrast, `crates/glance-app/src/hover_log.rs` shows the right pattern: a bounded channel, 5,000 lines/launch, 256 KiB rotation, `Logs/hover.log`, product-safe. The Settings bug was undiagnosable because nothing recorded its layout/show state; the notch has the same gap for every interaction except hover.

**Evidence (READ):** grep for `diag::log|eprintln` in `glance-ui`; `hover_log.rs:1–40`.

**Bug class:** a user report ("the tab didn't switch", "the tile click did nothing", "the notch didn't open") cannot be reconstructed from logs; the only evidence is a screenshot or a repro. This is an observability gap, not a crash.

**Blast radius:** support and regression triage for every notch feature; the release gate has rich counters but the shipped app does not.

**Target design:** one bounded `ui.log` writer (reuse `hover_log`'s `LogFile`), fed by a `Trace` enum at state transitions: `Phase`, `Tab`, `Hover`, `Click(key)`, `Command`, `NativeMedia(owner)`, `HitRegions(n)`, `Layout(key,rect)` on change. Sample/dedupe; never block the UI. Add a `--dump-ui-state` snapshot for bug reports. Also log the Settings layout/show state (cross-area).

**Estimated effect:** ~200 lines, and a user bug report becomes a timeline. Migration risk: none.

**How to verify:** a live run produces `ui.log` with a phase/tab/click timeline; a fault injection (occluded panel) shows the click/hit decision; log size bounded over a 20-minute soak.

---

### 08-F11 — `TimerKind` is maintained in three hand lists plus nine fields

**Severity: P2.** `TimerKind` has 9 variants. They must agree in four places:

1. `timer_slot_mut` (`notch_shell.rs:1262–1274`) maps each kind to a field.
2. `poll_timers` (`notch_shell.rs:1335–1345`) iterates a hand-written array.
3. `pending_timers` (`notch_shell.rs:1445–1455`) iterates another hand-written array.
4. The struct has nine `Option<PendingTimer>` fields (`notch_shell.rs:76–84`).

The `match` in (1) is exhaustive, so a new variant forces a field; but arrays (2) and (3) are not. A new `TimerKind` can be scheduled and never polled, or never reported, with no compiler error. The same pattern appears in `glance-core` effects (`ScheduleTimer/CancelTimer`) and in tests that assert `wake_deadline`.

**Evidence (READ):** the line ranges above; `TimerKind` definition in `glance-core/src/platform.rs`.

**Bug class:** a timer that silently never fires (hover, dormant, media grace, battery dismiss, preview) or a diagnostic that omits it. This is a hand-maintained invariant with a real user-visible failure mode (the notch never opens/collapses).

**Root design cause:** timers are stored as named fields plus parallel arrays instead of a single `[Option<PendingTimer>; N]` indexed by `TimerKind`.

**Blast radius:** all one-shot scheduling; the wake/sleep/dormant behavior; the release gate's "no timer left armed" checks.

**Target design:** `timers: [Option<PendingTimer>; TimerKind::COUNT]` with `TimerKind::index()`; one `iter()` over `TimerKind::ALL`; no per-kind field. Or a small `TimerSet` module in core with `schedule/cancel/due/next_deadline`.

**Estimated effect:** ~60 lines deleted; the class becomes structurally impossible. Migration risk: low.

**How to verify:** an exhaustive test that schedules every kind, polls, and asserts exactly one fire; a compile-time `COUNT` assertion.

---

### 08-F12 — Native media state is a four-flag mirror; constructors and resets are duplicated

**Severity: P2.** `NotchShellState` has 35 fields and two nearly identical constructors (`new` at `notch_shell.rs:126–166`, `from_app_config` at `168–208`) that repeat every field literal. The native media handoff adds four state mirrors:

- `native_media_time_active` (bool) mirrors sink acceptance.
- `native_compact_active` (bool) mirrors sink acceptance for the compact wing.
- `native_media_time_last` (`Option<MediaTimeUpdate>`) caches the last frame for dedupe.
- `next_media_time_due` (`Option<f64>`) mirrors the sink's timer deadline.
- `MusicLiveVisuals` adds `seek_visual_opacity`, `compact_left_opacity`, `scrub_fraction`, `seek_track_width` (`music.rs:110–129`).

These are reset in at least four places: `set_music_scene` (`notch_shell.rs:710–724`), `set_scene_phase` (`797–811`), `TrimEphemeralCaches` (`1193–1208`), and `refresh_native_media_time` branches (`422–475`). A missed reset leaves a native layer visible over the wrong content; REG-010 is exactly this class (compact glyphs visible after hide).

**Evidence (READ):** the ranges above; 35 fields counted.

**Bug class:** stale native state across scene/track/phase changes; "native owns the pixels but Rune thinks it doesn't" (or vice versa). Also constructor drift when a field is added to one but not the other.

**Root design cause:** no single `NativeMediaState` struct with one `reset()`; no `Default`/builder; flags derived in multiple places instead of one owner.

**Blast radius:** compact/expanded media, Deep Dormant, scene snapshots, tests, the gate.

**Target design:** one `NativeMedia { sink, last: Option<Frame>, owner: Owner, deadline: Option<f64> }` with `Owner::{None, RuneFallback, NativeExpanded, NativeCompact}` and one `reset()`. `NotchShellState` holds one field, not four. Constructors use `..Default::default()` or a builder. `MusicLiveVisuals` derives its opacity from `NativeMedia::owner`, not from independent setters.

**Estimated effect:** ~100 lines deleted; one state machine instead of four booleans; REG-010/131 class removed. Migration risk: low-medium (tests assert the flags; update them to assert the owner).

**How to verify:** a state-machine test that drives every transition (compact↔expanded↔dormant↔tab↔scrub↔pause) and asserts exactly one owner and no stale visible layer; a debug assertion at frame end that the owner matches the visible layers.

---

### 08-F13 — Three copies of seek geometry, two spring physics, stale style defaults

**Severity: P2.** The expanded seek row width is computed three times:

- `SEEK_TRACK_WIDTH = PLAYER_CONTENT_WIDTH - 2*SEEK_LABEL_WIDTH - 2*SEEK_ROW_GAP` (`music.rs:91–92`).
- In `build_player_pane`: `(PLAYER_CONTENT_WIDTH - 2*label_width - 2*SEEK_ROW_GAP).max(60.0)` (`music.rs:764–765`).
- In `set_media_time_scrubber_layout`: the same formula (`notch_shell.rs:365–366`), and a fourth derivation from the track rect in `set_media_time_track_layout` (`notch_shell.rs:391–398`).

Spring physics is implemented twice:

- Rune: `Spring::new(duration, bounce)` → `ω = 2π/duration`, `k = ω²`, `ζ = 1-bounce`, `c = 2ζω` (`rune-motion/src/spring.rs:7–14, 67–88`).
- Settings preview: `duration = duration_secs/2.0`, `stiffness = (2π/duration)²`, `damping = 2√k(1-bounce)` (`settings_window/views.rs:1569–1579`). The `/2.0` makes the preview 2× stiffer than the notch for the same `MotionSpec` (unless the autoreverse is intended to halve each leg; either way it is a second, undocumented mapping).

Style defaults drift: `MediaTimeStyle::default` says 3.0/8.0/1.5 (`media_time.rs:112–116`) and its doc says "3.0 pt", "8.0 pt", "1.5 pt", while the shipping theme is 2.0/6.0/1.0 (`theme.rs:366–368`). Tests use `Default` for live fixtures, so they exercise values the product never uses.

**Evidence (READ):** the lines above.

**Bug class:** label/track overlap at format changes (REG-010), preview animation that does not match the notch ("one motion language" false at the boundary), and tests that pass with defaults but not with shipping values.

**Root design cause:** constants/formulas are copied instead of derived from one `SeekMetrics`; spring→CA conversion is not in core; style defaults are a second source of truth.

**Blast radius:** expanded music layout, native seek row, Settings motion preview, hour-long/10-hour labels, motion-speed perception.

**Target design:** `SeekMetrics { pane, content, label, gap, track }` in core with `track_width(duration)` and `rects()`; `SpringPhysics::ca()` in core returning `(stiffness, damping, duration)` used by Settings and the native notch; delete the `Default` impls or derive them from the token table.

**Estimated effect:** ~80 lines deleted; one geometry and one spring. Migration risk: low.

**How to verify:** property test that all three derivations agree for durations 0, 59, 3599, 3600, 36000 s; a CA spring sample matches `Spring::sample` within tolerance; Settings preview and notch settle in the same time.

---

### 08-F14 — Icon cache is never trimmed; Deep Dormant's "100%" claim is false for icon Pixels

**Severity: P3.** `ICON_CACHE` is a process-global `HashMap<IconKey, Pixels>` (`icons.rs:27`), keyed by icon name, size bucket and exact RGB, with no clear function. `TrimEphemeralCaches` releases shelf thumbnails and artwork (`notch_shell.rs:1193–1212`) but not icon pixels. The module doc says the design leaves "zero glyph-atlas pages behind" (`icons.rs:1–8`), which is true for the glyph atlas but not for the image atlas: icon `Pixels` live in the shared image atlas (`rune-image/src/pixels.rs`), and the cache holds them forever. The cache is bounded (≈30 icons × 4 buckets × a handful of inks), so this is a few hundred KB to a few MB, not a leak, but it contradicts the Deep Dormant "release 100%" invariant and the memory budget.

**Evidence (READ):** `icons.rs:27, 35–66`; no `clear` call; `notch_shell.rs` trim path.

**Bug class:** small permanent memory retention after Deep Dormant; a future icon-heavy surface grows it; the gate's post-churn numbers include it but cannot attribute it.

**Root design cause:** the cache is a static without an owner/lifecycle; it was added to avoid Rune's glyph atlas, which traded one retained resource for another.

**Blast radius:** deep dormant floor (small), icon rendering after a trim (re-rasterization cost), memory attribution.

**Target design:** put the icon cache behind the foundation's image cache with an explicit `trim()` called by `TrimEphemeralCaches`, or use `NSImage`/`CGImage` cached per appearance and released on dormant. Add a telemetry gauge for icon bytes.

**Estimated effect:** ~20 lines; a truthful "100%" claim. Migration risk: none.

**How to verify:** Deep Dormant test asserts icon cache bytes == 0 and a subsequent compact draw re-rasterizes once; `footprint` shows no image-atlas pages after dormant.

---

### 08-F15 — Framework workarounds are load-bearing; a literal native port would be wrong

**Severity: P3.** The Rune view is shaped by Rune's costs, not just the design:

- `.clip_fade(0,0,0,0)` on the core to clip descendants to the animated shell without an offscreen layer (`notch_shell.rs:1618–1622`).
- `instant_changes()` on the first-mount body to avoid per-node opacity layers (`notch_shell.rs:1770–1776`).
- `Transition::none()` 24 times (e.g., `notch_shell.rs:1649, 1709, 1718, 1742, 1783, 1896, 1917`; `shelf.rs:315, 380, 398, 414, ...`) to suppress Rune's default transitions.
- `tx.live_only()` 7 times to avoid a commit (`notch_shell.rs:353, 377, 409, 785, 1412`).
- `park_settle_frames` to commit an empty tree before hiding so caches release (`notch_shell.rs:157, 1102, 1294–1304`).
- `shelf_pixel_pool` to reuse atlas slots (`notch_shell.rs:90–91, 608–624`).
- `memo` keys on revision + selection + minute + speed (`battery.rs:93`, `music.rs:666`, `calendar_strip.rs:63`, `shelf.rs:293, 303`).

**Evidence (READ):** the lines above; `grep -c 'Transition::none'` = 24.

**Bug class:** not a bug by itself, but a migration trap: these lines encode Rune-specific performance fixes. A native port that copies the structure will inherit `park_settle_frames`/`live_only`/`instant_changes` semantics that no longer apply, and a port that drops them may reintroduce the problems they solved (blank first frame, offscreen layers, cache retention).

**Root design cause:** the UI code is co-designed with the renderer's cost model; there is no renderer-neutral description.

**Blast radius:** any native rewrite; the first-frame content guarantee (`#31`), the collapse handoff, the GPU trim path.

**Target design:** the foundation's backend owns clipping/layer policy; views declare `clip: Shape`, `content_reveal: bool`, `cache: Ephemeral`, not `clip_fade`/`instant_changes`. The migration must re-derive the first-frame and collapse behavior from `ShellPresentation` + a native clip, not copy the Rune flags.

**Estimated effect:** ~50 lines of workaround disappear; the behavior becomes explicit. Migration risk: medium (these are subtle, tested behaviors).

**How to verify:** the existing first-frame/collapse tests ported to the foundation; a native screenshot at the first grow frame shows content clipped, not blank; Deep Dormant memory returns to baseline.

---

### 08-F16 — Shelf tile hit testing is a third geometry model

**Severity: P3.** Visible Shelf tiles are laid out by Taffy from `ShelfTrayMetrics` (`shelf.rs:47–109, 585–644`) but the window-wide press observer maps a point to a tile with `ShelfTrayMetrics::tile_index_at` (`shelf.rs:250–259`), a hand-written arithmetic model. The drop zones use `glance_core::drop::DropLayout` (`drop.rs:37–104`), and the native drag destination maps AppKit points into that layout (`glance-macos/drop.rs:28–58`). So one press involves three coordinate models: Taffy layout, `ShelfTrayMetrics` hit math, and core `DropLayout`; the native drop view adds a fourth (flipped/unflipped AppKit).

The test `shelf_ui.rs::tray_tiles_render_from_the_same_metrics_the_press_hit_test_uses` (lines 1196–1246) asserts they agree. That is a guard, not a structural guarantee. A 1 pt change to tile width, padding, or header height in one place breaks click/drag targeting; the comment at `shelf.rs:42–45` claims "there is deliberately no second copy", but there are copies of the *derived* geometry.

**Evidence (READ):** the ranges above; the test.

**Bug class:** click selects the wrong tile / drag starts from the wrong payload; a real risk when the native Shelf is ported. REG-045 (press vs drag) is adjacent.

**Root design cause:** the view layout is not exposed as a queryable tree; hit testing is re-derived from constants. The core `DropLayout` is a separate zone model, not the tile model.

**Blast radius:** Shelf selection, drag-out payload, context menu target, pagination; the native drop view.

**Target design:** the foundation exposes `UiTree::rect(key)` and `hit_test(point)`; `ShelfTrayMetrics` is deleted; the native drop view asks the same tree for the zone/tile at a point. `DropLayout` remains for zone-level routing only.

**Estimated effect:** ~100 lines deleted; one geometry. Migration risk: low.

**How to verify:** a property test that for every visible tile, the rendered rect contains its center and no other tile's center; a native drag test drops on the visual tile and asserts the same id.

---

### 08-F17 — Rune's overlay host and headless scene harness are unaccounted costs in #67

**Severity: P3.** #67's 5–7k estimate covers "the notch", but the current product also relies on Rune for:

- **Overlay host**: one non-activating `NSPanel` at `AboveOverlays`, top-edge placement, per-display retarget, key policy, capture exclusion, occlusion handling, 120 Hz `CVDisplayLink` pacing, prewarm, alpha reveal, surface/device loss recovery. Rune's overlay module is **17,400 lines** including tests; the macOS platform layer is **5,682 lines** (MEASURED: `wc -l`). Glance uses a subset, but the subset includes the hard parts (focus safety, occlusion, display placement, pacing).
- **Headless scenes**: `notch_app_spec` defines **40 scenes** (`main.rs:725–1043`) used for deterministic UI evidence. Rune's `--snap`/tooling renders them without a window. A native path needs an offscreen `NSView`/`CALayer` snapshot harness or the scenes and their pixel evidence disappear.
- **Input/event loop**: `Tx` wake deadlines, key routing, modifiers, key repeat, popup menus, open URL, scroll requests. About 10 `Tx` methods are used (grep), but they are the runtime's contract.

**Evidence (READ/MEASURED):** `wc -l` above; 40 scenes; `main.rs:2280–2316`.

**Bug class:** schedule/scope risk, not a runtime bug. If the plan assumes AppKit panels are trivial, the first ticket (#69) will absorb 1–2k lines of host behavior and the 5–7k budget will be spent before the Shelf.

**Root design cause:** the plan counts content lines, not the host/runtime it replaces. Rune is doing deep work that is invisible in `glance-ui`.

**Blast radius:** v1.4 schedule, focus safety (ADR 0003), multi-display, occlusion, release gate evidence.

**Target design:** count the host explicitly: either keep a small native `NotchPanel` module (~800–1,200 lines) with the focus/placement/pacing rules, or keep Rune only as a host while replacing the content (a hybrid). Add a native scene renderer (`cacheDisplay`/`CALayer.render`) for the 40 scenes, or move the scenes into a headless layout/screenshot test.

**Estimated effect:** +1–2k lines to the plan; the estimate becomes credible. Migration risk: medium.

**How to verify:** a host checklist (non-activating, first mouse, key explicit, capture, display retarget, occlusion, prewarm, no polling); the 40 scenes render offscreen and diff against v1.3.3 captures.

---

### 08-F18 — "One NSPanel per active display" conflicts with the current single-panel retarget

**Severity: P3.** #67 says: "One borderless, non-activating `NSPanel` per active display at the notch". The current app creates **one** overlay and retargets it with `SetOverlayDisplay` (`main.rs:1547–1561`; `resolve_initial_display_target`). A panel per display would:

- draw a notch on every display (a product behavior change, not parity),
- multiply panel/layer memory by display count,
- complicate focus safety (which panel can become key? which receives hover?),
- conflict with `OverlayOptions.display` and the passive edge monitor's single `target_display_id` (`hover.rs:74–110`).

**Evidence (READ):** #67 body; `main.rs:1547–1561`; `hover.rs`.

**Bug class:** scope/behavior change disguised as parity; potential memory regression on multi-display Macs.

**Root target design:** keep one panel retargeted to the active/preferred display for parity; add per-display panels only if the product explicitly wants a notch everywhere, and then measure the memory and focus rules.

**Estimated effect:** avoids an unnecessary multiplier and a focus-safety rewrite. Migration risk: low if clarified now.

**How to verify:** a multi-display test: only the target display shows the notch; `SetOverlayDisplay` moves it; memory is constant in display count.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | How to make it structural |
|---|---|---|---|
| Native media ownership vs Rune fallback visibility | `notch_shell.rs:254–307` (`native_*_visible`), `415–537` (`refresh_*`), `544–558` (`await_compact_layout`), `music.rs:176–192` (opacity setters), `notch_shell.rs:1193–1208` (trim) | Two layers draw, neither draws, or a stale layer paints over new content (REG-001/007/008/009/010/131) | One `NativeMedia { owner }` enum; opacity derived; one `reset()`; assert one owner per frame |
| Rune laid-out rect ≡ native layer rect | `music.rs:571–573, 609–611, 631–633, 779–781, 836–838` (`on_layout_tx`), `notch_shell.rs:333–410` (setters), `media_time.rs:414–538, 655–811` (apply) | Misplaced labels/seek thumb (REG-010/118), native row over wrong content | Foundation `UiTree::rect(key)`; native layer reads the same tree; no callbacks |
| Seek track width formula | `music.rs:91–92`, `764–765`, `notch_shell.rs:365–366`, `391–398` | Label/track overlap at `h:mm:ss`/`10:00:00` (REG-010) | One `SeekMetrics::track_width(duration)` |
| Spring physics | `rune-motion/src/spring.rs:7–14, 67–88`; `settings_window/views.rs:1569–1579`; future native notch | Preview/notch feel differ; regressions in motion-speed perception | `SpringPhysics::ca()` in core; all renderers call it |
| Theme/contrast tokens | `glance-ui/theme.rs:104–157, 224–343`; `glance-core/contrast.rs:224–280`; `settings_window/theme.rs`; `MediaTimeStyle` defaults | Restyle/contrast fixes don't reach all surfaces; native/Rune pixels differ (measured 3 drifts) | One token table in core; renderers convert |
| Reduce Motion resolution | `notch_shell.rs:221–223` (resolver), `shelf.rs:291,321,562,915`, `calendar_strip.rs:55`, `music.rs:570` | Shelf/Calendar animate under Reduce Motion (P2 bug) | `cx.motion()` resolved once; remove `motion_spec()` from view API |
| `TimerKind` ↔ timer fields/loops | `notch_shell.rs:76–84`, `1262–1274`, `1335–1345`, `1445–1455` | A timer schedules but never fires (hover/dormant/media) | `[Option<PendingTimer>; COUNT]` + `TimerKind::ALL` |
| `NotchShellState` construction/reset | `notch_shell.rs:126–166` vs `168–208`; resets at `710–724`, `797–811`, `1193–1208` | New field defaults differ; stale native state after scene/track/phase | `Default`/builder; one `NativeMedia::reset()` |
| UI element keys | ~60 `KEY_*` constants in `notch_shell/music/shelf/calendar/battery`; tests import them; `matched(KEY_TAB_ACTIVE_UNDERLINE)` at `notch_shell.rs:1736,1740` | Renames break tests or the matched underline; duplicate key paints twice | Foundation `Key` newtype; debug assertion unique keys per tree |
| Drawn tile ↔ press hit tile | `shelf.rs:47–109` (metrics/hit), `585–644` (layout), `1196–1246` (test), `glance-core/drop.rs:37–104` (zones), `glance-macos/drop.rs:28–58` | Wrong tile selected/dragged; drop lands in wrong zone | `UiTree::hit_test(point)`; delete `ShelfTrayMetrics` |
| Compact layout constants | `music.rs:73–103` (spectrum/art/pad/gap), `glance-core/media_time.rs:24–30` (`COMPACT_SPECTRUM_HEIGHT`), `theme.rs:372–386` | Bars/time/cover overlap the 202/220 pt housing; native style drift | One `CompactMetrics` in core; both renderers consume |
| Shell dimensions | `glance-core/display.rs:221–296`; tests hard-code 680/640/460/220/190/38/44 | Tests encode pixels, not tokens; a geometry change breaks dozens of asserts | Tests read `NotchDimensions` constants; no literals |
| Settings labels/identifiers/focus | `settings_window/pages.rs` (`setting_row` 10×, `set_identifier` 16×), `settings_window.rs:3074–3082` (`focus_chains`), `3372` (`install_focus_chain`), `views.rs` (labels) | Missing row/label/focus/clip (the user's General bug); controls unreachable by Tab | `Row { key, label, help, control }` derives all four |
| Settings theme registry | `views.rs:42–110` (`LABELS`, `IMAGE_VIEWS`, `CONTROLS`, `RESTYLE_HOOK`), `theme.rs` | Appearance change leaves stale colours; registry retains views | Foundation restyles from the tree; no global registry |
| Accessibility | 3 labels (`shelf.rs:489`, `notch_shell.rs:1833`, `music.rs:645`), 0 roles, 18 press handlers; `#75` deferred | Unnamed controls; VoiceOver unusable | `Role`/`Label` required by `View` constructors; a11y tree test |
| Native scene list | `main.rs:725–1043` (40 scenes), `notch_shell.rs:790–877` (scene hooks) | Native path loses deterministic pixel evidence | Foundation scene builder + offscreen snapshot |
| Icon cache lifetime | `icons.rs:27,35–66`; no trim; `notch_shell.rs:1193–1212` | Deep Dormant retains image-atlas bytes; "100%" false | `ImageCache::trim()` called by trim path |
| Motion speed ↔ preview duration | `motion.rs:242–265` (scale springs), `settings_window.rs:2745–2751` (reads `notch_enter`), `views.rs:1569–1579` (halves duration) | Settings preview feels faster than the notch | `SpringPhysics::ca()`; remove `/2.0` or document autoreverse |
| Hit region encoding | Rune `pointer.rs:633` says `(x0,y0,x1,y1)`; tests treat as `(x,y,w,h)` (`notch_shell.rs` test 147/226) | Future hit-region assertions wrong; shape checks misread | Foundation `Rect` type with named fields; one encoding |

---

## 4. State inventory

| Piece of state | Owner | Duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| Phase (`WarmDormant`, `CompactPill`, `ExpandedNotch`, `DeepDormant`) | `NotchMachine` | `live_phase: AtomicU8` in app (`main.rs:2257`), `ShellPresentation` mode | Machine transition; app mirror updated in command sink | Mirror can lag; gate reads phase from atomic |
| Hover/fence/dismissal | `NotchMachine` | `PassiveEdgeTracker::pointer_inside` (`hover.rs`), Rune hover callbacks | Edge monitor + machine events; `PointerWakeArmed` | Two input sources; REG-024/025/047/157 |
| Timer deadlines | `NotchShellState` fields | `next_spectrum_due`, `next_media_time_due`, `presentation.next_deadline`, `PendingTimer`s | Poll reschedules; `tx.wake_at` | Multiple clocks; missing timer kind; stale deadline |
| Shell geometry/presentation | `ShellPresentation` (core) | `presentation_dims` in view (`notch_shell.rs:1568–1572`), `park_settle_dims`, Rune spring pose | `begin_expand/collapse/advance/reset` | Geometry vs pose can diverge; `dimensions()` returns target, not interpolated |
| Native media ownership | `MusicLiveVisuals` + `NotchShellState` | `native_media_time_active`, `native_compact_active`, `native_media_time_last`, opacity `Live`s, sink acceptance | Every refresh/reset | Four mirrors; REG-010/131 |
| Native media geometry | `NotchShellState` | `native_media_time_geometry`, `native_compact_*` rects, Rune layout callbacks | Set on every layout; reset on scene/phase | Stale rect after layout change |
| Media clock/position | `PlaybackClock` (core) | `MediaTrack.position_secs` (provider snapshot), native `MediaTimeFrame`, Rune `LiveText` | ADR 0002; receipt-anchored | Fabricated 0:00 (REG-002/006); native/Rune drift |
| Artwork | `MediaState` durable store + `MusicLiveVisuals.artwork` (`Pixels`) | `artwork_fingerprint`, `set_artwork` upload, shelf thumbnails | Fingerprint change; Deep Dormant clear/re-upload | Metadata-only snapshots erase cover (REG-139); stale GPU slot |
| Shelf selection/highlight | `ShelfState` (core) | `PressShelfItem` on mouse-down, `on_press` on release, `close_fence` | Press/release/drag/selection events | Press vs drag ambiguity (REG-045) |
| Shelf thumbnails | `ShelfState` cache + `shelf_pixels` map/pool + `Pixels` | `thumbnail_epoch`, `sync_shelf_pixels`, `set_shelf_thumbnail_bytes` | Epoch; trim; image atlas eviction | Stale epoch (test), retained bytes, pool reuse |
| Drop target/zone | `DropState` (core) | Native `drop.rs` `target_at`; Rune `on_drop_hover/files`; `DropLayout` | Drag session enter/leave/drop | Coordinate/flip drift; REG-118 class |
| Share session/fence | `ShareState` (core) | `active`, `last_outcome`, `close_fenced` | Share started/completed/failed/cancelled | Fence stuck (REG-045/047) |
| Calendar week/selection/minute | `CalendarState` (core) | `calendar_now_epoch_secs` in UI, memo key `(revision, selected_day, minute, speed)` | Calendar events + midnight timer | Memo misses reduced motion/now; stale minute |
| Settings model | `SettingsModel`/`SettingsSession` (core) | `settings_slot` app mirror, `SettingsSync` | Action sink + telemetry sampler | Two windows / stale sync (REG-070/078/110) |
| Theme/appearance | `Palette` (UI) + `Palette` (core) + Settings theme | 3 copies; `NOTCH_BLACK` separate | Appearance change / `viewDidChangeEffectiveAppearance` | Drift (measured) |
| Motion preference | `AppConfig.motion_speed` + `MotionSpec` | `reduced_motion: Cell<bool>` in UI; `motion_spec()` vs `motion_spec_for`; Settings preview | `view` records reduced; config update | Shelf/Calendar ignore it (P2) |
| Icon cache | static `ICON_CACHE` | `Pixels` in image atlas | None | Never trimmed (P3) |
| Test/scene overrides | `set_*_scene` methods | `machine.set_for_scene`, native state resets | Scene setup | Diverges from production path; 40 scenes |

---

## 5. Performance & memory notes for this area

### 5.1 Measured numbers (from the repo)

| Measurement | Value | Source |
|---|---:|---|
| Deep dormant | 11.91 MB | v1.3.2 gate, brief |
| Warm dormant | 11.91 MB | v1.3.2 |
| Compact (no media) | 18.72 MB | v1.3.2 |
| Expanded settled | 28.24 MB (v1.3.2) / 34.16 MB (v1.3.3 final) | brief / `docs/settings-redesign-status.md` |
| Settings open / closed | 26.33 / 22.72 MB (v1.3.2); 26.61 / 23.27 (v1.3.3) | brief / docs |
| Startup high-water | 66.58 MB | v1.3.2 |
| Hover peak | 124–133 MB (user), 109.70 MB gate peak (v1.3.3) | #67 / docs |
| AGX/IOGPU pool per live device | 45–55 MB | #67 |
| Native prototype peak | 16.4 MB, 120 fps, 0/1,863 dropped | #65 |
| Native Settings | 26–38 MB vs 114 MB Rune Settings | #62/#67 |
| Release binary | 26,234,320 B (v1.3.3) | `docs/settings-redesign-status.md:22` |
| DMG | 11 MB | README |
| 20-min soak (v1.3.3) | settled 21.02 MB, drift −3.33 MB, max 47.88 MB, graphics ≤3.86 MB | docs |

**Caveat:** the "~50 MB settled floor" in #67 comes from #64 (v1.3.0-era). The v1.3.3 soak above does not show it. The remaining, well-evidenced problem is the **draw-time AGX pool and the hover/startup peak**, not a proven permanent floor. Re-baseline before committing the v1.4 business case (open question 9.1).

### 5.2 Allocation and GPU notes

- **Metal device creation** parses Metal's binary archive (~23k small allocations) and charges the driver pool. Every `ReleaseGpuSurface`/`ParkGpuSurface` → `prewarm` cycle repeats it (#64). The prewarm path creates the device during the hover delay (`main.rs:1572–1578`), which is why the extra p95 is only +10.23 ms, not a visible stall — but the memory is still paid.
- **Glyph atlas** grows from 256 KiB rows to 2,048 rows (4 MiB max) per page (`rune-text/src/atlas.rs:16–22`); the old fixed 4 MiB first page (REG-112) is fixed in this rev. Glance uses a small glyph set; the first page is likely 256–512 KiB. The module doc's "4 MB icon atlas" is stale for this rev.
- **Image atlas** is 1,024² per page, 16 pages/64 MiB max (`rune-image/src/pixels.rs:9–15`); Glance's artwork is ≤180² (~126 KB) and thumbnails ≤16 × 38²; the icon cache adds a few hundred KB.
- **Per-frame view allocation**: `view()` builds a fresh `El` tree each commit (70 text nodes, ~129 containers, 18 handlers); `memo` avoids clean subtrees, but the shell still allocates. During expand/collapse this runs at 120 Hz. A native declarative tree with reconciliation would allocate only changed nodes, or none if retained.
- **`Live`/`LiveText`**: the spectrum, seek fill/thumb and time labels update GPU uniforms without a commit; that is a genuinely good Rune feature and the only reason the 1 Hz/30 Hz paths avoid full rebuilds.
- **Native siblings**: `media_time.rs` allocates a handful of `CALayer`s and a 253×14 pt backing store (~28 KB at 2×); it is cheap. The expensive part is the handoff logic and its bugs, not the layers.
- **Timers/wakes**: 9 one-shot `TimerKind`s + presentation deadlines + media deadline + spectrum tick. The product is designed for zero idle wakes (REG-021); any regression here is a CPU/battery bug. The poll loop re-arms each pending timer every frame (`notch_shell.rs:1358–1360`), which is cheap but means a missed slot is silent.

### 5.3 What Rune costs beyond memory

- **Dependency graph:** `cargo tree -p glance-ui` = 208 unique crates; `glance-core` = 42, `glance-macos` = 43; **166 crates are added only by `glance-ui`/Rune** (MEASURED, `cargo tree --offline`). The full workspace is 212.
- **Source mass:** Rune checkout 985,131 lines; the compiled closure includes the heavy crates below. Total ~0.9M lines of third-party UI/render/text source, versus Glance's own 106k lines of Rust.

| Heavy crate | Rust lines | Why it is in the graph |
|---|---:|---|
| `rune` | 415,419 | element tree, runtime, renderer, hosts |
| `naga` | 119,035 | WGSL/SPIR-V shader translation (wgpu) |
| `winit` (fork) | 60,736 | window/event loop |
| `wgpu-hal` (fork) | 56,573 | Metal backend HAL |
| `wgpu-core` | 51,878 | wgpu device/queue |
| `harfrust` | 34,329 | text shaping |
| `swash` | 26,528 | glyph rasterization |
| `parley` | 14,110 | text layout |
| `rune-text` | 37,390 | shaping/raster/atlas |
| `rune-media` | 22,581 | media pipeline (pulled by `rune`) |
| `rune-motion` | 12,585 | springs/scene |
| `rune-image` | 11,763 | image atlas/decode |
| `rune-gpu` | 11,019 | device/backends |
| `rune-core` | 9,342 | primitives/machine |
| `rune-taffy` | 6,219 | retained layout |
| `procwatch` | 1,645 | telemetry/allocator |

- **Pins/patches:** 8 direct Rune-repo dependencies (`procwatch`, `rune`, `rune-core`, `rune-motion`, `rune-text`, `parley_engine`, `wgpu-hal`, `winit`) and 3 `[patch.crates-io]` forks. The fork carries Glance-specific commits (`KeyPolicy::Explicit`, prewarmed reveal, memory/atlas fixes); it must be maintained and re-certified on every bump.
- **Binary/build:** release binary 26.23 MB (v1.3.3, +3.76 MiB from `panic=unwind`); DMG 11 MB. Rune's own hello target is ≤5 MiB (`PLAN.md:532`). A native build removes 166 crates; estimate **8–12 MB smaller binary** and **2–4× faster clean build** (INFERRED/SPECULATIVE; #77 plans to measure). The exact numbers should be measured, not assumed.
- **What Glance gets:** flex layout (Taffy), text shaping/rasterization (Parley/CoreText-matched), springs (rune-motion), input/hit/scroll/drag/popup, AccessKit a11y, image atlas, one-draw-call Metal renderer, the overlay host (non-activating panel, key policy, capture exclusion, display placement, prewarm, pacing), and headless scene tooling. This is a lot of depth for 5.8k lines of app code. Any replacement must replace the **parts it uses**, not just the paint call.

---

## 6. Testability & observability

### 6.1 What the tests assert today

| File | Tests | Lines | Asserts | Portability |
|---|---:|---:|---|---|
| `theme.rs` | 11 | 521 | palette validity, WCAG, harmonization, typography, source-string bans | Pure; type swap; source-string tests should die |
| `contrast.rs` | 2 | 628 | every foreground/background pairing, washes, artwork/calendar colors | Pure; keep |
| `notch_shell.rs` | 7 | 598 | phases, exact shell rects, hit region count, deferred collapse, timer wakes, multi-display/fullscreen | Rune runtime; behavior port, pixel asserts rewrite |
| `notch_presentation.rs` | 11 | 678 | first-frame content, monotonic grow, no sideways slide, clip containment, opacity/blur, reduced motion, park/defer ordering | Rune runtime; core state port, per-frame pixels need native sampling |
| `overlay_grow.rs` | 3 | 237 | screen-space center fixed across canvas resize, grow monotonic | Rune runtime; geometry port, canvas simulation rewrite |
| `motion_speed.rs` | 3 | 226 | content on first frame at 0.5/1/2×, snappy grows further, underline flies faster | Rune runtime; spring sampling port |
| `tab_nav.rs` | 4 | 362 | one matched underline, flight monotonic, destination label, no capsule, rapid switches | Rune runtime; matched-geometry behavior needs native equivalent |
| `music.rs` | 29 | 1,691 | compact bounds/art/spectrum, labels, scrub, transport commands, native handoff, timers, clock cadence, reduce motion, cover retention | Rune + native sink; split: behavior to core, pixels to layout tree, native handoff deleted with F1 |
| `calendar_strip.rs` | 12 | 951 | access states, day selection, agenda scroll, week nav, reminder toggle, midnight wake, truncation | Rune runtime; behavior port, rects rewrite |
| `shelf_ui.rs` | 21 | 1,604 | empty/drop, pagination, 16 items, drag payloads, context menu, multi-select, delete, hit metrics, Quick Look, text tiles, image export | Rune runtime; behavior port, drag/hit to foundation |
| `airdrop_ui.rs` | 3 | 503 | zone drop, share fence, warm drop order, context menu, quick share | Rune runtime; behavior port |
| `battery_ui.rs` | 3 | 287 | alert phase, auto-dismiss, header pill, proportional fill | Rune runtime; behavior port |
| `wake.rs` | 6 | 445 | prewarm, first-frame content, trace stages, 100-wake p95, bounded trace | Rune runtime; core wake trace port |
| `tray_and_config_shell.rs` | 3 | 157 | tray commands, config forwarding, gear/esc | Rune runtime; behavior port |
| **Total** | **123** | **9,383** | | **13 pure; 110 runtime** |

**Brittleness:** the layout tests assert exact `[x,y,w,h]` to 0.5 pt (e.g., `monochrome_layout.rs:186–195`, `shelf_ui.rs:110–114`, `calendar_strip.rs:528–545`). They encode Taffy's output and the current design tokens; a token change or a 1 pt Taffy change breaks many tests. They also caught real regressions (REG-040, REG-134, REG-010), so they are valuable, not gratuitous — the fix is a headless layout model with named metrics, not deleting them.

**What cannot be tested without the OS today:** whether the native sibling is actually on screen (tests use a fake sink), frame pacing, occlusion/click-through (REG-157), focus safety, Settings timing, drag pasteboard, Quick Look, AirDrop. Those are live tests (`glance-macos/tests/*_live.rs`, 27 files) and the vsession harness.

### 6.2 What a native migration needs for testability

1. **Headless `UiTree`**: layout/style/a11y/hit can be tested on Linux and macOS without a window. This is the only way to keep the 110 runtime tests' intent.
2. **A native scene runner**: 40 scenes → render an `NSView`/`CALayer` offscreen (`cacheDisplayInRect:toBitmapImageRep:` or `CALayer.render(in:)`) and diff PNGs; or a headless layout tree + a small screenshot smoke set.
3. **A fake native sink**: the current `MediaTimeSink` pattern is good; keep it for a native content layer so the clock/handoff can be tested without a panel.
4. **Live gates**: `footprint` (graphics=0), CA commit timing, 120 fps pacing, focus/cursor, occlusion, 20-min soak.

### 6.3 Observability today

- `diag::log("calendar", ...)` only (`notch_shell.rs:962`).
- `GLANCE_WAKE_TRACE` optional stderr line (`notch_shell.rs:1380`).
- `hover.log` in the app (bounded, good) for hover decisions (`hover_log.rs`).
- Gate counters (`timer_fires`, `pending_timers`, wake trace) exist but only in test/gate builds or via probes.
- **Missing:** a shipped, bounded UI interaction log; a state snapshot; native handoff decisions; hit-region/click routing; Settings layout/show state.

A user bug report in this area today gives: a screenshot, a phase if the gate was running, and possibly a hover line. It does not give the click target, the tab, the selection, or why a native layer was visible/hidden. The `hover_log` pattern should be generalized.

---

## 7. Target architecture for this area

### 7.1 The foundation (the deep module)

**Name:** `glance-ui` (new content; the old crate is deleted) or `glance-ui-core` + `glance-ui-macos`.

**One description.** A `View` is plain data, no platform types:

```rust
pub struct View {
    pub key: Key,                 // stable identity, derived from the model where possible
    pub role: Role,               // Group, Button, Tab, Tile, Text, Image, Scroll, Separator, ...
    pub label: Cow<'static, str>, // required for interactive/text roles
    pub value: Option<String>,    // a11y value (percent, time, selection count)
    pub frame: Frame,             // Fill, Fixed(w,h), Hug, Flex { grow, shrink, basis }
    pub style: Style,             // bg, border, radius, opacity, text style, image
    pub layout: Layout,           // Row/Col/Grid, gap, padding, align, justify
    pub behaviour: Behaviour,     // Press(Command), Drag(DragSpec), Drop(Zone), Hover, Scroll
    pub children: Vec<View>,
    pub state: ViewState,         // selected, disabled, highlighted, focused
}

pub trait Model { fn view(&self, cx: &ViewCx) -> View; }
```

**One layout.** Map `View` to `taffy` (already a pure Rust crate in the graph, 6.2k lines, no GPU). `LayoutEngine::measure(&View, size) -> UiTree` gives every node a `Rect`. This is the key decision: do not hand-write frames in view code. Taffy already implements flex/grid/block and is what Rune uses today, so the existing pixel expectations can be reproduced.

**One animation.** `Animator` reads `MotionSpec` and applies CA springs:

```rust
pub struct SpringPhysics { stiffness: f64, damping: f64, mass: f64 }
impl Spring { pub fn ca(self) -> SpringPhysics { ... } } // k=ω², c=2ζω
```

`Animator::set(key, Anim::Spring(MotionSpec::notch_enter), from, to)` creates/retargets `CASpringAnimation` on `bounds`/`position`/`opacity`/`cornerRadius`. Reduce Motion is resolved once (`MotionSpec::reduced`) and replaces travel with instant/0.12 s feedback. No view declares its own duration.

**One hit test.** `UiTree::hit_test(point) -> Option<Key>` walks the layout tree in paint order and tests the node's `Shape` (rect, rounded rect, concave path). The backend's `NSView::hitTest:` delegates to it; hit regions are derived from the tree, not from a paint pass. Path-accurate click-through for the notch shoulders.

**One accessibility tree.** `UiTree::a11y() -> A11yNode` from the same `View`; the macOS backend builds `NSAccessibilityElement`s (or sets roles on real controls) and maps `action` to `Behaviour::Press`. Roles/labels are required by the `View` constructors, so a control without a label fails the a11y test.

**One token table.** `glance-core::theme` with `Rgb`/`Srgba` tokens and roles. `glance-ui` and `glance-macos` convert to `Color`/`NSColor`/`CGColor`. No second palette.

**One text/image layer factory.** `TextLayer` wraps `CATextLayer` (system font, tabular numbers, measured via `CTLine`); `ImageLayer` wraps `CALayer.contents` (artwork, thumbnails, icons) with a bounded cache that `TrimEphemeralCaches` can clear.

**One runtime.** `GlanceRuntime` on the main `CFRunLoop`: `schedule(kind, deadline)`, one `CFRunLoopTimer` at the earliest deadline, `dispatch(event)`, `invalidate(keys)`, `commit()`. No polling, no idle thread, no duplicate `Tx`/`poll`/`wake_at` layers. It reuses the existing `ShellPresentation`, `NotchMachine`, `MotionSpec` and `PlatformCommand` seam.

**Backends.** `LayerBackend` for the notch (CALayers, no NSView per element) and `AppKitBackend` for Settings (real `NSButton`/`NSSlider`/`NSSegmentedControl`/`NSPopUpButton` for accessibility and native look). Both consume the same `View` tree and layout.

### 7.2 How the notch looks on it

```rust
fn notch(state: &NotchShellState, cx: &ViewCx) -> View {
    let dims = cx.presentation.dimensions();
    col().key("notch-root").fill().center_top().child(
        row().key("silhouette").shape(Shape::notch(dims)).motion(cx.motion.notch_enter)
            .hit(Behaviour::Hover(Command::PointerEnteredNotch))
            .child(shoulder(Left, dims))
            .child(core(dims, cx))
            .child(shoulder(Right, dims)),
    )
}
```

`core` is a clipped column; the expanded body is a fixed-size child clipped by the core's shape; the tab underline is a `matched` child; the compact/expanded media are declared once, not split by the renderer.

The native media layer becomes unnecessary: the seek row and the compact time/synth are just views in the same tree. The 1 Hz label update is a `set_text` on a `CATextLayer` (no full-tree commit) or a small `LiveText` equivalent; the synth bars are CA keyframe animations on three `CALayer`s (the existing `CompactSynth` values) — the same code `media_time.rs` already has, but inside the tree rather than a sibling overlay.

### 7.3 How Settings looks on it

```rust
Row { key: "motion-speed", label: "Animation Speed",
      help: "How quickly the notch opens and closes.",
      control: Control::Segmented(&["Calm", "Balanced", "Snappy"], model.motion_tier) }
```

`Page`, `Section`, `Row` are data. The AppKit backend creates the control, sets the identifier from `key`, writes the label once, appends to the focus chain in row order, and inserts the divider. The `SettingsModel` already exposes every value and action (`glance-core/src/settings.rs:251–580`), so the page is a pure mapping.

### 7.4 Before/after estimates

| Area | Today | Foundation + views | Delta |
|---|---:|---:|---:|
| Foundation (description, layout, style, animation, hit, a11y, text, backend, runtime) | 0 | 3,500–4,500 | +4k |
| Notch shell + compact + Home + Shelf + header/tabs | 5,806 | 3,000–3,500 | −2.5k |
| Settings | 10,793 | 1,200–1,800 | −9k |
| Native media-time sibling | 1,740 | 0 (absorbed) | −1.7k |
| Native drop/hover/window helpers | 2,227 | 2,227 (reused) | 0 |
| **Total UI code** | **~20,566** | **~8,000–10,000** | **−10k to −12k** |

**Bug classes removed:** two-renderer handoff (F1), theme drift (F5), reduced-motion omission (F6), unnamed controls (F7), draw-coupled/rectangular hit (F8), timer-list omission (F11), native-state mirrors (F12), geometry/spring copies (F13), icon retention (F14), Settings wiring (F4). That is 10 classes, not a polish pass.

**What it does not solve:** Metal is gone only if the backend is native CA; the foundation itself has no GPU. Memory becomes 22–32 MB (native CA), not 0. The Settings 17 ms ceiling still needs measurement; the foundation's layout must be fast enough (Taffy on 3 pages is microseconds; the cost is AppKit control creation, already solved by the current prebuild).

### 7.5 Alternatives, honestly compared

| Option | Peak / idle memory | Latency | FPS | New/changed lines | Bug surface | Risk | Effort |
|---|---|---|---|---:|---|---|---|
| **(a) Keep Rune, fix device lifetime/memory** | 55–70 MB peak if device kept; 124–133 MB if recreated per reveal; 19–30 MB idle | 100–110 ms (hover delay dominates) | 120 (8.34 ms p50) | 1–2k (device pool, archive cache, prewarm) | High: two renderers remain; *no* configuration reaches 25–35 MB while drawing | Medium | 2–4 weeks |
| **(b) Bare native per #67** | 16–32 MB | ~100 ms | 120 | 8–12k for parity (5–7k optimistic) | High: per-control layout/focus/label/hit/a11y, same class as Settings | High: 5–8 weeks, 11 tickets, no shared foundation | 5–8 weeks |
| **(c) Native + shared foundation** | 22–32 MB | ~100 ms | 120 | 3.5–4.5k foundation + 3–3.5k notch + 1.2–1.8k Settings | Low–medium: structural layout/style/hit/a11y; one model | Medium: foundation must be proven; Settings timing | 8–12 weeks |
| **(d) SwiftUI/AppKit via Swift target** | 25–45 MB (SwiftUI hosting + layers) | ~100 ms | 120 | 1.5–3k Swift + bridge | Low UI code, high integration: two toolchains, FFI for core state, gate/vsession expects Rust | High: violates #67 "no Swift"; release/build process changes | 6–9 weeks |
| **(e) Rune renderer out of process (XPC helper)** | 20–30 MB in Glance; AGX in helper | +5–15 ms IPC | 120 | 1.5–2.5k IPC/shared surface | Medium: private `CAContext`/IOSurface, new failure modes, Rune + 166 crates remain | Very high: unsupported/private APIs; harder than native | 4–6 weeks + Rune maintenance |

**Reading the table.** (a) is the cheapest but fails the user's stated memory target; it is a stopgap at best. (b) meets memory but repeats the Settings mistake and does not reduce the maintenance surface; it is a renderer swap. (c) is the only option that both meets memory and removes the bug class; it costs more upfront but deletes ~10k lines. (d) has the least UI code and the best built-in a11y, but it breaks the single-language build and the user's explicit constraint; it is a legitimate option only if the user reconsiders "Rust only". (e) is an interesting fallback if Glance must keep Rune's layout/text/a11y: it moves the pool out of the app process without a UI rewrite, but it relies on private window-server surfaces and keeps the 166-crate graph; not recommended without a spike.

### 7.6 Migration path that stays shippable

**Phase 0 — v1.3.x stopgaps (1–3 days).** Fix the cheap, real bugs found here without changing architecture: Reduce Motion in Shelf/Calendar (F6); roles/labels for the 24 controls (F7); one theme table or at least align the three drifted values (F5); `MediaTimeStyle` defaults (F13); icon cache trim (F14); a bounded `ui.log` (F10). Ship as 1.3.4.

**Phase 1 — decouple core (1–2 weeks).** Move `rune_core::machine` (`Attempt`, `Effects`, `Seq`, 151 lines) and `rune_motion::Spring` (191 lines) into `glance-core`; update 415 references across 8 core files. `glance-core` builds and tests on Linux with no Rune dependency (ticket #68's first half). No UI change.

**Phase 2 — foundation (2–3 weeks).** Build `View`/`UiTree`/`LayoutEngine`/`Style`/`Animator`/`Hit`/`A11y`/`Text`/`LayerBackend`/`AppKitBackend`/`GlanceRuntime` with headless tests. Prove it on one Settings page offscreen and one static notch scene; no product switch.

**Phase 3 — native compact (1–2 weeks).** Port compact shell + media pill + battery alert onto the foundation, reusing `media_time.rs`'s CA synth/keyframe code and `MusicLiveVisuals`' clock logic. Behind `GLANCE_NOTCH=native`; measure 16–25 MB, 120 fps, 0 dropped.

**Phase 4 — native expanded shell + Home (2–3 weeks).** Port shell, tabs, header, music card, calendar strip. Reuse `ShellPresentation`, `MotionSpec`, `DropLayout`, `CalendarState`; the only new code is the view declarations and the native clip/shape.

**Phase 5 — native Shelf (2–4 weeks).** Port AirDrop column, tray, tiles, paging, selection, drag out/in, context menus, Quick Look, paste. Reuse `drop.rs` and `shelf.rs` (macOS) and `ShelfState`. This is the riskiest phase; do it last, behind the flag.

**Phase 6 — Settings on the foundation (1–2 weeks).** Replace `pages.rs`/`views.rs` construction with `Page`/`Row` data over AppKit controls; delete the theme registry, manual focus chains and identifier calls. Keep the 17 ms ceiling and live tests green.

**Phase 7 — cutover (1 week).** Native default; delete `glance-ui`, 8 pins, 3 patches, 166 crates; measure app size and clean build against v1.3.3; update ADRs (new ADR: native rendering and the Rune exit). Keep `v1.3.3` tags and DMG untouched.

**Shippable at every step:** both paths build and pass the functional gate; the flag is read once (`GLANCE_NOTCH`), not scattered; core is renderer-free from phase 1; the foundation has headless tests from phase 2; each ported surface has screenshot/memory/fps acceptance before it replaces the Rune surface.

If schedule pressure forces a choice, do **not** collapse phases 2 and 3 into "bare native now": that is option (b) and it recreates the Settings problem. Ship phase 0 + 1, keep Rune for the notch, and use the foundation first for Settings (phase 6) as the proving ground; the notch can follow when the foundation is proven.

---

## 8. Cross-area observations

- `crates/glance-core/src/motion.rs:11` depends on `rune_motion::Spring`; `machine.rs:3`, `battery.rs:9`, `calendar.rs:10`, `media.rs:12`, `media_session.rs:10`, `share.rs:12`, `shelf.rs:14`, `platform.rs:4` depend on `rune_core::machine`. #68's "decouple core" is 415 references, not a rename (core auditor).
- `crates/glance-app/src/main.rs:718–1043` has 40 headless scenes; a native path needs an offscreen scene runner or loses pixel evidence (test/gate auditor).
- `crates/glance-app/src/hover_log.rs` is the model for bounded UI logging; the notch has nothing equivalent (observability auditor).
- `crates/glance-macos/src/settings_window/theme.rs:1–4` claims an exact mirror of `glance-ui` but uses `glance-core`'s palette; the three drifts are real (Settings auditor).
- `crates/glance-macos/src/settings_window/views.rs:1569–1579` duplicates spring physics and halves the duration; `settings_window.rs:2745–2751` passes `notch_enter` (Settings auditor, motion auditor).
- `crates/glance-macos/src/media_time.rs:1–21` is the native-UI precedent: 1,740 lines for a small row; its `hitTest:nil` and mode flags are exactly the handoff pattern to avoid (media auditor).
- `crates/glance-macos/src/drop.rs:28–58` maps AppKit points into `glance_core::drop::DropLayout`; a native Shelf must keep this mapping or delete it (drop/Shelf auditor).
- `crates/glance-macos/src/hover.rs` already implements the passive edge monitor; a native notch can reuse it instead of reimplementing hover (input auditor).
- `docs/regressions.md` REG-157/156 show the vsession harness depends on Rune's regions/occlusion; native hitTest changes the contract (vsession/test auditor).
- `docs/adr/0003-focus-safety.md` names Rune `KeyPolicy::Explicit`; a native panel must preserve "never key on hover, explicit Shelf keys" (focus auditor).
- `docs/settings-redesign-status.md:46–50` shows the v1.3.3 soak is 21 MB / no drift, contradicting #67's "~50 MB floor"; re-baseline the v1.4 case (performance auditor).
- `crates/glance-app/src/main.rs:1547–1561` uses one overlay and `SetOverlayDisplay`; #67's "one panel per display" is a product change, not parity (multi-display auditor).

---

## 9. Open questions for the user / lead

**9.1 Is the v1.4 memory case based on current numbers?** #67 uses #64's ~50 MB long-session floor, but the v1.3.3 soak reports 21.02 MB settled / −3.33 MB drift. The hard, current problems are the 45–55 MB AGX pool, 124–133 MB hover peak and 66 MB startup. Please approve a v1.3.3 re-baseline (hover peak, startup, 20-min soak) before committing the plan; if the floor is gone, the case for native is still strong (peak/startup), but the expected benefit is smaller.

**9.2 Is a shared foundation worth 3–4 extra weeks over #67's bare port?** It deletes ~10k lines and removes the Settings bug class, but it delays the memory win. My recommendation is yes, with Settings as the first proving ground. If the user wants the memory win first, do option (b) as a throwaway behind the flag and plan the foundation immediately after; do not ship (b) as the final architecture.

**9.3 Is SwiftUI genuinely excluded?** #67 says "Rust only, no Swift". SwiftUI would have the least UI code and the best built-in accessibility, but it adds a second toolchain, an FFI bridge for `glance-core`, and a release-gate rewrite. If the user is open to it, it deserves a 1-week spike; if not, (c) is the answer.

**9.4 What is the acceptable multi-display behavior?** One notch on the active/preferred display (current), or a notch on every display (#67 wording)? The latter multiplies panels/layers and focus rules; decide before #69.

**9.5 What is the accessibility bar?** "VoiceOver can read every control" (#75) is a large per-control cost in a bare native UI. With the foundation it is structural. If accessibility is a hard requirement, it is another argument for (c) and for doing it before the Shelf.

---

## 10. Coverage table

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-ui/src/notch_shell.rs` | 1,921 | Yes |
| `crates/glance-ui/src/music.rs` | 1,016 | Yes |
| `crates/glance-ui/src/shelf.rs` | 1,106 | Yes |
| `crates/glance-ui/src/calendar_strip.rs` | 702 | Yes |
| `crates/glance-ui/src/theme.rs` | 407 | Yes |
| `crates/glance-ui/src/icons.rs` | 350 | Yes |
| `crates/glance-ui/src/battery.rs` | 201 | Yes |
| `crates/glance-ui/src/hotkey.rs` | 67 | Yes |
| `crates/glance-ui/src/contrast.rs` | 25 | Yes |
| `crates/glance-ui/src/lib.rs` | 11 | Yes |
| `crates/glance-ui/tests/airdrop_ui.rs` | 503 | Yes |
| `crates/glance-ui/tests/battery_ui.rs` | 287 | Yes |
| `crates/glance-ui/tests/calendar_strip.rs` | 951 | Yes |
| `crates/glance-ui/tests/contrast.rs` | 628 | Yes |
| `crates/glance-ui/tests/monochrome_layout.rs` | 495 | Yes |
| `crates/glance-ui/tests/motion_speed.rs` | 226 | Yes |
| `crates/glance-ui/tests/music.rs` | 1,691 | Yes |
| `crates/glance-ui/tests/notch_presentation.rs` | 678 | Yes |
| `crates/glance-ui/tests/notch_shell.rs` | 598 | Yes |
| `crates/glance-ui/tests/overlay_grow.rs` | 237 | Yes |
| `crates/glance-ui/tests/shelf_ui.rs` | 1,604 | Yes |
| `crates/glance-ui/tests/tab_nav.rs` | 362 | Yes |
| `crates/glance-ui/tests/theme.rs` | 521 | Yes |
| `crates/glance-ui/tests/tray_and_config_shell.rs` | 157 | Yes |
| `crates/glance-ui/tests/wake.rs` | 445 | Yes |
| `crates/glance-ui/Cargo.toml` | 15 | Yes |
| `Cargo.toml` (workspace) | 75 | Yes |
| `crates/glance-app/src/main.rs` | 7,279 | Partial: 1–120, 700–1000, 1110–1230, 1510–1700, 1995–2040, 2250–2410, 7180–7279; grep for all `rune`/`glance_ui`/`PlatformCommand` sites. |
| `crates/glance-macos/src/media_time.rs` | 1,740 | Partial: 1–920 detailed; 921–1,740 skimmed (session/teardown/live helpers). |
| `crates/glance-macos/src/settings_window/theme.rs` | 90 | Yes |
| `crates/glance-macos/src/settings_window/pages.rs` | 1,104 | Partial: 1–140; grep for row/identifier/focus sites. |
| `crates/glance-macos/src/settings_window/views.rs` | 2,732 | Partial: 1–120, 1480–1580; grep for layout/spring/a11y sites. |
| `crates/glance-macos/src/settings_window.rs` | 5,834 | Partial: header/1–120; grep for build/focus/theme sites; cited lines. |
| `crates/glance-macos/src/drop.rs` | 833 | Partial: 1–120; grep for layout/coordinate sites. |
| `crates/glance-macos/src/hover.rs` | 614 | Partial: 1–90; grep for monitor API. |
| `crates/glance-macos/src/window.rs` | 586 | Partial: 1–260; grep for first-mouse/status. |
| `crates/glance-core/src/motion.rs` | 323 | Yes |
| `crates/glance-core/src/presentation.rs` | 294 | Yes |
| `crates/glance-core/src/media_time.rs` | 599 | Partial: 1–140; grep for geometry/style. |
| `crates/glance-core/src/contrast.rs` | 663 | Partial: 1–305; grep for palette/pairings. |
| `crates/glance-core/src/drop.rs` | 300+ | Partial: 1–120; constants/layout. |
| Rune `ARCHITECTURE.md` | 147 | Yes |
| Rune `crates/rune-motion/src/spring.rs` | 191 | Yes |
| Rune `crates/rune-text/src/atlas.rs` | ~450 | Partial: 1–60, 150–170, 430–445. |
| Rune `crates/rune-image/src/pixels.rs` | ~300 | Partial: 1–120. |
| Rune `crates/rune/src/overlay/lifetime.rs` | 658 | Partial: 1–140. |
| Rune `crates/rune/src/overlay.rs` + `overlay/*.rs` | 17,400 | Not fully; `overlay.rs:580–610`, `surface.rs:150–160`, `pointer.rs:633`, `lifetime.rs`, grep for prewarm/release/keys. |
| Rune `crates/rune/src/platform/macos/*` | 5,682 | Not fully; grep/wc. |
| Rune `crates/rune/src/el/a11y.rs` | ~700 | Partial: 1–80, 600–700. |
| Issues #63 #64 #65 #67 #68–#78 | — | Yes (all bodies/comments read). |
| `README.md` memory/gate lines | — | Lines 50–65 read. |
| `docs/regressions.md` | 202 | Partial: UI/media/settings rows read (grep). |
| `docs/settings-redesign-status.md` | ~650 | Partial: 1–80, 185–210, 363–395, grep. |
| `docs/adr/0003-focus-safety.md` | — | Header/decision read. |
