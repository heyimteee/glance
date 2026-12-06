# 07 — macOS windowing, hover/input, focus, full-screen detection and displays audit

Auditor scope: `crates/glance-macos/src/{window.rs,hover.rs,fullscreen.rs,display.rs,focus.rs,objc_guard.rs}`, the rest of `crates/glance-macos/src` not owned by other auditors (skim only for cross-calls), the core counterparts `crates/glance-core/src/{display.rs,focus.rs,hotkey.rs,wake.rs}`, the tests `crates/glance-macos/tests/{hover_tracker.rs,fullscreen_parser.rs,notch_logic.rs,settings_hover_protocol_live.rs}`, `crates/glance-e2e/tests/{notch_mouse_events.rs,live_window.rs}`, `crates/glance-app/tests/{hotkey_live.rs,wake_live.rs}`, and `docs/adr/0003-focus-safety.md`. Commit: 02629e6.

## 0. Executive summary

The notch itself is a well-chosen native window: a non-activating `NSPanel` at level 27, on every Space, key only through an explicit `KeyGate`; that part of the platform layer is sound. The failure is above the window: "pointer near the notch" is computed by **five independent mechanisms** (a Glance `NSEvent` global monitor, Rune's per-panel pointer state with a 120 Hz poll, Rune element hover, a winit tracking rect, and the core machine's own `hovered`/`dismissed` flags), "which display is active" has **four copies**, and "full screen" has **three copies**. Every mechanism has its own enable/disable lifecycle, so each transition needs a synthetic "re-arm with the current state" event; that synthetic event is the direct cause of the worst bug cluster in the product (`REG-024`, `REG-025`, `REG-026`, `REG-027`, `REG-029`, #82) and of a live latent bug I found in the display path (F2). Focus safety is enforced by convention and a stale ADR, not by structure; in the current default non-activating Settings mode the restore path can activate an app the user did not come from (F3).

- **Top 10 findings**
  1. **P1** — Five pointer-presence detectors and 38 direct writes to three hover booleans; the arm/re-arm/synthetic-entry/fence cycle is the root of the hover regression cluster (07-F1).
  2. **P1** — A screen-parameter change clears the compact-pill focus rect; only two of three owners re-push it, so connecting a display while a media pill is shown kills wing hover until the pill changes phase (07-F2).
  3. **P1** — Settings focus restore can steal activation after a non-activating open; `end_settings_focus` never checks whether Glance ever took activation or is still frontmost, and ADR 0003 still describes mode A (07-F3).
  4. **P1** — The 788-line full-screen detector has no end-to-end test that a real full-screen Space is detected; UUID identity across SkyLight and ColorSync is unverified, and the window-list fallback treats any covering window as full screen (07-F4).
  5. **P2** — Settings hover suspension is keyed to key-window, not app activation; opening a menu or sheet resigns key and re-arms the notch under the open Settings UI (07-F5).
  6. **P2** — Rune's 120 Hz `Regions` pointer poll still runs whenever the expanded notch is visible; the same mechanism measured 307 wakes in 3 s and ~1% CPU for the idle pill before `REG-021` (07-F6).
  7. **P2** — Panic containment is three different mechanisms; ~20 AppKit blocks swallow panics silently, `schedule_main*` blocks have no guard, and contained panics go to `eprintln!`, which a Finder-launched `.app` never records (07-F7).
  8. **P2** — Test seams ship in the product and the E2E suite drives synthetic `msg_send` events straight into the view, bypassing `ignoresMouseEvents`, hit testing and `acceptsFirstMouse`; there is no click-through test (07-F8).
  9. **P2** — Display and full-screen state are computed by two independent observers; initial snapshots are captured before the command sink exists, and `try_borrow_mut` drops updates silently (07-F9).
  10. **P2** — A user bug report about auto-hide, display targeting or a contained panic cannot be diagnosed from `Glance.log`; there is no display/fullscreen log and no revision id (07-F10).
- **Highest-leverage change:** replace the arm/disarm pointer monitor plus machine flags with **one always-on `InputHub`** that owns a single `NSEvent` monitor, compares against the **current shape published by the shell**, and emits edge events only; delete `SetPassiveEdgeMonitor`, `SetPassiveEdgeFocus`, `PointerWakeArmed`, the synthetic-hover timer, the dismissal fence, Rune's element-hover dispatch for the notch, and the 120 Hz poll. This removes an entire regression class and roughly 1,000 lines (07-F1, §7).

## 1. Map of the area

### 1.1 Files and responsibilities (MEASURED, `wc -l`)

| File | Lines | Responsibility |
|---|---:|---|
| `crates/glance-macos/src/window.rs` | 586 | Settings window movement seam, first-mouse pin, and **test-only** overlay introspection/synthetic input/capture APIs |
| `crates/glance-macos/src/hover.rs` | 614 | Pure `PassiveEdgeTracker` (wake band, pill focus, drag filter) + `GlobalEdgeMonitor` (`NSEvent` global monitor) + `resign_key_window` |
| `crates/glance-macos/src/fullscreen.rs` | 788 | SkyLight `CGSCopyManagedDisplaySpaces` parsing, `CGWindowListCopyWindowInfo` fallback, merge, `FullscreenMonitor` observers |
| `crates/glance-macos/src/display.rs` | 224 | `NSScreen` enumeration, ColorSync UUID, notch geometry, active display, screen-parameter observer |
| `crates/glance-macos/src/focus.rs` | 224 | Settings focus session adapter: capture frontmost, invalidate on resign-active, cooperative restore, activation helpers |
| `crates/glance-macos/src/objc_guard.rs` | 79 | `guarded`/`guarded_void` panic containment and logging |
| `crates/glance-core/src/display.rs` | 512 | `Rect`, `DisplayGeometry`, notch/pill geometry, wake/hysteresis rects, `resolve_target_display`, fullscreen auto-hide policy |
| `crates/glance-core/src/focus.rs` | 242 | Pure `SettingsFocusSession` (Held/Invalidated), focus snapshot/change, focus-ring inset |
| `crates/glance-core/src/hotkey.rs` | 266 | Pure `ShelfPasteShortcut` lifecycle (one `Cmd+V`, sticky conflict) |
| `crates/glance-core/src/wake.rs` | 269 | Bounded wake trace (six stages, 16-sample ring) |
| `crates/glance-macos/src/tray.rs` | 484 | `NSStatusItem`/`NSMenu`; **two** deferent panic mechanisms |
| `crates/glance-macos/src/quicklook.rs` | 641 | Non-activating Quick Look panel; a good precedent for focus restore |
| `crates/glance-app/src/main.rs` | 7,279 | The actual wiring: monitor install order, command sink, settings open/close handlers, 65 env hooks |
| `crates/glance-core/src/machine.rs` | 2,609 | Notch state machine; 219 `hover` mentions and 38 hover-state writes |

### 1.2 How the notch window is created and configured

Glance does not create the notch window itself. It builds a Rune `OverlaySpec` (`crates/glance-app/src/main.rs:2280-2313`) and Rune adopts winit's content view into an `NSPanel` (`rune@81a4765:crates/rune/src/platform/macos.rs:260-330`):

- **Level 27** (`OverlayLevel::AboveOverlays` → `overlay_panel_native_options`, `rune@81a4765:crates/rune/src/platform/macos.rs:250-253`).
- **Style** `Borderless | NonactivatingPanel`, `setFloatingPanel(true)`, `setBecomesKeyOnlyIfNeeded(!click_takes_keys(keys))`, `setHidesOnDeactivate(false)`, clear background (`rune@.../macos.rs:278-312`).
- **Collection behaviour** `CanJoinAllSpaces | Stationary | IgnoresCycle | FullScreenAuxiliary | CanJoinAllApplications` (`rune@.../macos.rs:290-296`). This is why the notch appears over other apps' full-screen Spaces and does not move with Mission Control.
- **Activation policy** Accessory: Rune's event loop starts with `ActivationPolicy::Accessory` and no default menu (`rune@.../window/event_loop.rs:143`); `scripts/bundle-macos.sh:147` sets `LSUIElement`.
- **Key/main** `canBecomeKeyWindow` returns the `KeyGate` answer; `canBecomeMainWindow` is always false (`rune@.../macos.rs:57-70`). `KeyPolicy::Explicit` admits keys only after `request_keys` and until `release_keys`, hide, or AppKit resignation (`rune@.../overlay/keys.rs:52-96`).
- **Mouse** `setIgnoresMouseEvents(options.input.resolved(interactive) != OverlayInput::All)` (`rune@.../macos.rs:312`). With `OverlayInput::None` the panel is fully click-through; with `Regions` a **120 Hz poll** flips the whole-window ignore flag as the pointer crosses Rune hit regions (`rune@.../platform/macos/pointer.rs:133-160, 168-175, 207-227`).
- **First mouse** Glance pins `acceptsFirstMouse:` to true with a runtime subclass, scoped to the overlay view (`crates/glance-macos/src/window.rs:355-440`).
- **Drop target** a transparent `NSView` is installed per panel creation (`crates/glance-app/src/main.rs:2321-2339`; `crates/glance-macos/src/drop.rs`).

The window's actual input policy is therefore **not in Glance's repo**. It is split between `main.rs` (which sends `OverlayInput`/`KeyPolicy`/level), Rune (which owns the panel, the poll and the ignore flip), and core (`PlatformCommand`). Three owners for one window.

| Property | Value | Set by | Consequence / risk |
|---|---|---|---|
| Window class | `NSPanel` subclass `RuneOverlayPanel` | Rune `adopt_kind` | `canBecomeKeyWindow`/`occlusionState`/`constrainFrameRect:` overrides live in the dependency |
| Level | 27 (`AboveOverlays`) | `main.rs:2305` → Rune map | Above menu bar and other panels; test asserts frame, not level |
| Style | Borderless + NonactivatingPanel | Rune | Click never activates; key only through gate |
| Collection | All Spaces + Stationary + FullScreenAuxiliary + CanJoinAllApplications | Rune | Visible over other apps' full-screen Spaces; re-joined on show only |
| Activation policy | Accessory (`LSUIElement`) | Rune event loop + bundle plist | No Dock icon; cooperative activation is restricted |
| Key policy | `Explicit` | `main.rs:2309` | Hover never keys; Shelf click requests |
| Input policy | `None` → `Regions` on compact entry/expand | machine `SetOverlayInput` | Whole-window ignore flip + 120 Hz poll while Regions |
| Prewarm | `true` unless suspended | `main.rs:2311` | Alpha-0 panel exists before first hover; no order-in animation |
| GPU release | `release_gpu_when_hidden()` | `main.rs:2314` | Deep dormant destroys panel/surface/device |
| Capture exclusion | config | `main.rs:2306` | `setSharingType` none/read-only |
| First mouse | pinned true | `window.rs:408-430` | Runtime subclass scoped to overlay view |

### 1.3 The five pointer-presence mechanisms

| # | Mechanism | Where | Enabled when | Shape | Event source | Latency |
|---|---|---|---|---|---|---|
| A | Glance `GlobalEdgeMonitor` | `hover.rs:328-572` | Warm/Deep Dormant, Compact (machine `SetPassiveEdgeMonitor`) | notch wake band, pill focus rect | `NSEvent` global monitor (`MouseMoved`, `LeftMouseDown`, `LeftMouseDragged`, `LeftMouseUp`) | run-loop turn |
| B | Rune `PointerState` + 120 Hz poll | `rune@.../platform/macos/pointer.rs` | Panel visible AND `OverlayInput::Regions` AND hit regions non-empty | Rune layout regions | `NSEvent` global + local monitors + timer poll; flips `ignoresMouseEvents` | ≤8.3 ms + run-loop |
| C | Rune element `on_hover_change` | `crates/glance-ui/src/notch_shell.rs:1657-1673` | Panel interactive and not `collapsing` | silhouette element bounds | Rune pointer hit test | frame |
| D | winit tracking rect | `rune@.../vendor/winit/src/platform_impl/macos/view.rs:168-192, 679-691` | View installed | whole 680×220 content view | `addTrackingRect` → `CursorEntered/Exited` | AppKit |
| E | Core machine flags | `machine.rs:139-145, 1020-1226` | always | — | events A + C | — |

Only one or two are *active at once* (A in dormant/compact, B+C+D in expanded), but all five describe "is the pointer on the notch" and all feed the same three booleans (`hovered`, `pointer_inside`, `dismissed`). There is no single owner and no cross-checking.

### 1.4 Control flow

```
                 AppKit main thread                                   Rune update (main)
 ┌──────────────────────────────────────────────┐        ┌───────────────────────────────────┐
 │ NSEvent global monitor (A)                   │        │ NotchShellState::dispatch(event)  │
 │  mouseMoved/drag → PassiveEdgeTracker        │ update │   → NotchMachine.handle(...)      │
 │  crossing ──► EdgeWakeEvent ────────────────►├───────►│   → PlatformCommand effects       │
 │                                              │        │   → command_sink (main.rs)        │
 │ NSWorkspace / NSNotification observers       │        │       → Rune overlay / OS         │
 │  space/app/screen ──► FullscreenMonitor ────►├───────►│                                   │
 │  screen ──► DisplayObserver ────────────────►├───────►│                                   │
 └──────────────────────────────────────────────┘        └───────────────────────────────────┘
                                                                     │
                                  ┌──────────────────────────────────┴─────────────────────┐
                                  ▼                                                        ▼
                    Rune panel (level 27, nonactivating)              core machine state
                    PointerState poll + monitors (B)                  hovered/pointer_inside/
                    element hover (C)                                 dismissed, focus rect,
                    ignoresMouseEvents flip                           fullscreen states,
                                                                      settings_open, timers
```

Threads: all of the above runs on the AppKit main thread. Worker threads exist for artwork, thumbnails, telemetry and the hover log writer, and every one of them reaches the UI through `OverlayHandle::update`, which queues. No monitor callback was found on a non-main thread; `MainThreadMarker::new()` is used as the gate in every installer and adapter entry point (`hover.rs:589`, `display.rs:151/160`, `fullscreen.rs:780`, `focus.rs:85/101/149`). This discipline is good.

### 1.5 What the machine does with presence

`on_pointer_entered` / `on_pointer_left` / `on_pointer_wake_armed` / `on_drag_wake` (`machine.rs:1020-1235`) turn presence into phase changes and timers:

- Hover enter arms `TimerKind::HoverEnter` for `hover_delay` (100 ms default) after prewarming the surface (`machine.rs:2399-2407`, `1152`).
- A monitor re-arm with the cursor inside arms `TimerKind::SyntheticHoverEnter` for `SYNTHETIC_HOVER_DEBOUNCE` 120 ms (`machine.rs:2473-2481`).
- A leave arms `TimerKind::HoverLeave` for 300 ms (`machine.rs:2174-2184`).
- Escape/toggle set `dismissed = pointer_inside` so a parked cursor cannot reopen (`machine.rs:1400`, `1436`).
- Expanding disables the passive monitor (`machine.rs:2194`) and enables Rune `Regions` (`2197`); collapsing re-enables it, but the UI **defers** `SetPassiveEdgeMonitor{true}` until the shrink animation finishes (`crates/glance-ui/src/notch_shell.rs:1130-1138`).

That deferral plus the 120 ms synthetic debounce is a measurable dead zone after every collapse (F12).

## 2. Findings

### 07-F1 — Five pointer-presence detectors and 38 direct writes to three hover flags

**Severity: P1** (likely bug class; the largest maintenance cost in the area).

**Evidence (READ / MEASURED).**
- The five mechanisms are enumerated in §1.3. `crates/glance-macos/src/hover.rs` allocates a tracker whose state is *reset* on every re-arm: `set_displays` clears `focus_rect` (`hover.rs:89-91`), `set_enabled(true)` calls `sync_initial_pointer_appkit` and then `announce_armed` (`hover.rs:480-552`), `set_focus_rect` emits `Armed { pointer_inside }` (`hover.rs:441-460`).
- The machine holds `hovered`, `pointer_inside`, and `dismissed` (`machine.rs:138-145`). `rg -n "self\.(hovered|pointer_inside|dismissed) =" crates/glance-core/src/machine.rs` returns **38 assignments** across 21 functions (556-561, 944, 996-1000, 1030, 1038, 1051, 1062, 1068, 1115, 1135, 1188-1189, 1203, 1311, 1354, 1394, 1400, 1434, 1436, 1541, 1568, 1605, 1851, 1854, 1883-1885, 1924, 2161-2162, 2189, 2274, 2303, 2332). `machine.rs` mentions `hover` on 219 lines and `hover|pointer|dismissed|synthetic` on 280 lines (MEASURED).
- The synthetic-entry handler alone is 88 lines of nested branches (`machine.rs:1020-1107`).
- `hovered` is not presence: it is also set true by a pasted text result (`machine.rs:1541`), pasted files (`1568`), a pasted image (`1605`), and a dropped file (`1311`), and a rejected payload (`1354`). `pointer_inside` was added specifically because `hovered` is not pointer presence (`machine.rs:334-339` computes presence; `hotkey` gates on it at `1463`). Two booleans for two concepts, but both are still set in 38 places.

**Bug class.** Stale presence state + re-arm races. The tracker resets its inside state when it is re-armed, then announces a snapshot; the machine must interpret that snapshot against a phase and a dismissal fence that may have changed in between. Every bug is a disagreement between one of the five detectors and the machine.

**Known bugs in this class.**
- `REG-024` (#82): "hover dead with hour-long media: a focus re-arm with the cursor outside left the dismissal/park fence set."
- `REG-025` (#84): "the dismissal fence latched with the pointer away (Preview collapse, menu Toggle, Esc, Trim & Park, park while deep)."
- `REG-026` (#84): "hover dead after Settings was closed during its staged build."
- `REG-027` (#84): "hover stayed suspended while Settings was left open behind another app."
- `REG-029` (#84): "any transition re-armed the hover monitor while Settings was frontmost" — no single predicate.
- `REG-133` (#17): "hover was unreliable before the 100 ms wake band and re-arm debounce."
- `REG-022`: wings stopped hovering because idle passivity was implemented by disabling input, not by keeping a focus rect.

**Root design cause.** The monitor is a resource with an `enabled` boolean instead of a long-lived sensor. Because it is disabled while expanded (to avoid duplicating Rune's view hover), every re-enable must reconstruct the current pointer state and hand it to a state machine that also keeps its own copy. The `Armed` event, `sync_initial_pointer_*`, `recheck_focus`, `SYNTHETIC_HOVER_DEBOUNCE`, and `dismissed` fence all exist to patch that reconstruction. If the tracker simply stayed alive and delta-based, the inside state would never be lost: Escape would leave `inside = true` until a real leave, which is exactly the fence, for free.

**Blast radius.** Every hover, every Settings open/close, every display change, every dormancy transition, and the scoped `Cmd+V` registration (which reads `pointer_inside`). The machine's 2,609 lines interleave hover with phase and display logic, so a change to one transition risks the others.

**Target design.** One `InputHub` adapter + one pure `PresenceTracker` (sketch in §7.1). Delete the arm/disarm commands, `Armed`, the synthetic timer, the fence, and the Rune view-hover dispatch. The tracker owns `inside` continuously; the machine consumes `Entered/Left/DragEntered/DragLeft` deltas and never resets presence on phase changes.

**Estimated effect.** ~250 lines deleted from `hover.rs` (sync/recheck/arm/disarm), ~200 from `machine.rs` (armed handler, synthetic timer, fence writes), ~30 from `platform.rs` (two commands, one event), ~50 from `main.rs` (wiring), ~300 test lines simplified. Five regression guards become unnecessary; one new invariant ("presence is a delta against the current shape") replaces them. Migration risk: medium (the input path is user-critical); mitigated by shadow mode (§7.3).

**How to verify.** A model test with 10,000 randomized shape/phase/pointer sequences asserting `inside == pointer in union(shapes)` and no duplicate edge events; a live 100-cycle hover run through the real HID path (`wake_live.rs` extended to compact→expanded→compact) with zero stale openings; the existing `hover_rearm.rs` suite rewritten against the new events and expected to shrink.

---

### 07-F2 — Display reconfiguration erases the compact-pill focus rect; only two of three owners restore it

**Severity: P1** (concrete latent user-visible bug in a common action).

**Evidence (READ / INFERRED).**
- `GlobalEdgeMonitor::set_displays` unconditionally does `self.focus_rect = None;` before comparing rects (`crates/glance-macos/src/hover.rs:89-91`), even when the target display and its geometry are unchanged.
- The display observer calls `monitor.set_displays(updated_displays.clone())` on **every** `NSApplicationDidChangeScreenParametersNotification` (`crates/glance-app/src/main.rs:3247-3253`).
- The machine re-pushes the focus rect in only two places: after a **target switch** while in `CompactPill` (`machine.rs:950-958`), and on `SettingsClosed` (`machine.rs:1929-1934`).
- `target_changed` is only true when the selected display id/frame/geometry differs (`machine.rs:929-934`). Connecting an unrelated monitor, changing the target display's resolution in a way that keeps its frame, toggling "Displays have separate Spaces", or any other screen-parameter notification while the selected display is unchanged leaves `target_changed == false`.
- Result: tracker `focus_rect == None`, machine `phase == CompactPill`, no `SetPassiveEdgeFocus` is sent. `contains_point` then falls back to `wake_rect` (the ~262 pt notch band) instead of the 460 pt pill (`hover.rs:258-271`). The wing area no longer wakes, so hovering a wing does nothing until the pill leaves `CompactPill` and re-enters (or Settings closes).
- The authors already know the rect can be lost: `on_settings_closed` says "Restore the wider pill focus the open cleared, so its wings hover again" (`machine.rs:1929-1931`). The display path has no equivalent.

**Bug class.** Derived state erased by a broad resync, with a partial restore list. This is the same class as `REG-022` and `REG-140`, one layer down.

**Known bugs.** `REG-022` (wings stopped hovering), `REG-140` (stale passive-hover rect on disconnect/rearrange), `REG-024` (stale fence on re-arm). No issue yet for this exact path because it requires a visible pill plus a screen notification; that is a daily action for laptop + external users.

**Root design cause.** The focus rect is stored in the adapter (`PassiveEdgeTracker.focus_rect`) and in the machine's derivation (`compact_pill_focus_rect`), and the adapter's resync clears it without asking the owner to republish. The UI also derives the same pill shape independently. Three copies, three invalidation stories.

**Blast radius.** Compact music/battery pill hover, click consumption on the pill, and the hover-scoped `Cmd+V` (the pill must expand first). Any multi-display user with a playing track.

**Target design.** The shape is always derived, never stored: `InputHub` asks the core for `input_shapes(phase, geometry)` on every comparison, or receives a `PublishInputShape(Vec<Rect>)` command whenever the phase/geometry changes. A display update changes `displays`, re-derives the shape, and recomputes `inside` without emitting an event. No restore list.

**Estimated effect.** Deletes `focus_rect` from the tracker and `SetPassiveEdgeFocus` from the command set (~60 lines), removes two restore sites and three tests that pin them, and eliminates this bug class. Migration risk: low.

**How to verify.** A pure test: `CompactPill` + focus rect, apply `DisplaysChanged` with the same target and an extra display, assert the focus rect remains the pill and a wing point still enters. A live test on a Mac with two displays: start a track, plug/unplug the second display, hover the wing, assert expansion. Both are currently missing.

---

### 07-F3 — Settings focus restore can activate an unrelated app; ADR 0003 describes a mode the product no longer uses

**Severity: P1** (violates the product's own "never steal focus" invariant on a common path).

**Evidence (READ / INFERRED).**
- `docs/adr/0003-focus-safety.md:17-25` says "The overlay uses Rune `KeyPolicy::Explicit` … The panel is non-activating" (still true) and `:59-66` says "A foreground Settings open starts a one-shot `SettingsFocusSession` that records the previous frontmost app, **yields activation to Settings**, and restores the previous app on close."
- That was true for mode A. Since `5639ff0` (2026-11-29) and by default in `activation_mode()` (`crates/glance-macos/src/settings_window.rs:342-353`), Settings opens as a **non-activating `NSPanel`**: `orderFrontRegardless` + deferred `makeKeyWindow` (`settings_window.rs:3475-3481, 3537-3549`). The commit message says "B nonactivating panel is key 16/20 but keeps the user's app frontmost 20/20"; `docs/focus-ab-b.txt` records `front=TextEdit` across all 20 runs (while `active=true` in 16, an inconsistency in the harness field, but frontmost is the contract).
- `show()` still unconditionally calls `focus::begin_settings_focus()` (`settings_window.rs:3473-3474`), which captures the frontmost app (`focus.rs:84-94`).
- Invalidation is `NSApplicationDidResignActiveNotification` (`focus.rs:46-77, 57-61`). A non-activating panel does not make Glance active; if it never activates, that notification never fires when the user switches apps, so the captured target stays `Held`.
- On close, `end_settings_focus` (`focus.rs:100-123`) calls `yieldActivationToApplication(previous)` and `previous.activateWithOptions(empty)`. It never checks `NSApplication.isActive()`, never checks whether Glance ever took activation, and never checks who is frontmost **now**.
- Concrete sequence: Settings opened from app X (captured); user switches to app Y; user clicks back into the Settings panel (non-activating, Y stays frontmost); user closes Settings with the close button (a Glance interaction, so macOS may grant the subsequent activation). Glance requests X to activate, moving the user out of Y. That is focus theft caused by a close, exactly what ADR 0003 forbids.
- `quicklook.rs` already implements the correct stronger check for its own panel: capture `previous_frontmost`, set a `USER_SWITCHED` flag on resign-active, and on close `resume_keys = !switched && frontmost_pid() == previous_frontmost` (`quicklook.rs:472-477, 568-579`). Settings has no `frontmost == previous` check.

**Bug class.** A lifecycle contract captured under one activation mode, then reused under another; an invariant enforced by convention (`begin`/`end` pairing) instead of by evidence of what actually happened.

**Known bugs.** `REG-042`/`REG-138` are about Settings timing, not focus; `5f48cde` restored gate ceilings; `a22a5eb` fixed invalidation on a *reported* switch. There is no regression guard for "close must not activate when the app never activated."

**Blast radius.** Any user who keeps Settings open, switches apps, returns to Settings, then closes it. The window is a menu-bar utility; this is normal use. It also contradicts the user-facing promise in ADR 0003 and the release gate's focus contract (which only measures open stages, not close).

**Target design.** Replace the convention with an `ActivationLedger`:
```rust
struct ActivationLedger {
    previous: Option<FrontmostApp>, // captured before open
    took_activation: bool,          // set only if NSApp.isActive() became true
}
fn end(&mut self) -> Option<FrontmostApp> {
    if !self.took_activation { return None; }
    let front = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    if front.processIdentifier() != std::process::id() as i32 { return None; }
    self.previous.take()
}
```
`begin` records `took_activation = NSApp.isActive() || activation mode activates`; an observer sets it when the app becomes active. `end` requires Glance still frontmost, exactly like QuickLook. Make the activation call take a `UserGesture` token constructible only in the tray/notch click handlers, so a future background path cannot compile an activation.

**Estimated effect.** ~40 lines changed in `focus.rs`, ~20 in `settings_window.rs`; ADR rewritten; one new live test. Migration risk: low. This is a correctness fix, not a refactor.

**How to verify.** Live A/B (three apps): open Settings from X, switch to Y, click Settings, close; assert frontmost stays Y and `end_settings_focus()` returns false. Repeat in mode A (Immediate/AfterMenu) where Glance did activate: assert X is restored only if still frontmost at close. Add to `scripts/focus-ab.sh` and `settings_hover_protocol_live.rs`.

---

### 07-F4 — The full-screen detector is a 788-line untested decision path with unverified UUID identity and over-broad fallback heuristics

**Severity: P1** (user-visible pill hide/show; no end-to-end proof).

**Evidence (READ / MEASURED / SPECULATIVE).**
- Approach: private SkyLight `CGSCopyManagedDisplaySpaces` via `dlopen`/`dlsym` (`fullscreen.rs:259-317`), parsed into `RawDisplaySpaces` (`:319-418`); a public `CGWindowListCopyWindowInfo` fallback (`:494-573`); merge (`:197-221`). It is genuinely event-driven: `NSWorkspaceActiveSpaceDidChangeNotification`, `NSWorkspaceDidActivateApplicationNotification`, and `NSApplicationDidChangeScreenParametersNotification`, with a `Drop` that removes every token (`:659-774`). No timers. Good.
- `query_with_skylight` re-enumerates displays and resolves a bundle id per PID on every event (`:575-597`). `bundle_id_for_pid` wraps an autorelease pool but is called per PID; no cache within one query.
- The pure parser tests cover desktop/Split View/`"Main"` alias and the fallback exclusions (`crates/glance-macos/tests/fullscreen_parser.rs`, 221 lines). `notch_logic.rs` covers empty/unmappable identifiers. The **live** test only asserts that the initial snapshot is non-empty and that repeated installs do not leak FDs (`crates/glance-macos/tests/fullscreen_live.rs:42-89`). It never enters a full-screen Space, never checks a known full-screen app, never runs on two displays, never exercises Stage Manager, and never checks that the parsed display UUIDs equal `connected_displays()` UUIDs.
- UUID identity is assumed: SkyLight's `"Display Identifier"` is used as-is (`fullscreen.rs:344-347`), while `DisplayGeometry.uuid` comes from `CGDisplayCreateUUIDFromDisplayID` (`display.rs:33-48`). `should_auto_hide_for_fullscreen` compares them case-insensitively (`core/display.rs:493-495`). If the formats differ (dashes, case, Sidecar/AirPlay IDs), auto-hide silently never matches. No test asserts the two strings are equal on a live Mac.
- The fallback marks a display full screen when **any** non-system, non-self window at layer 0–23 covers the full frame within 2 pt (`fullscreen.rs:130-191`). It does not consider the frontmost app or z-order. When "Automatically hide and show the menu bar" is enabled, a maximized window may cover the full `NSScreen.frame` (the menu bar is hidden and `visibleFrame` can equal `frame`), so the pill is likely to auto-hide under a normal maximized app. Likewise any background app's borderless full-display window triggers it. (INFERRED; needs a live matrix.)
- Stage Manager: a full-screen app in a stage may leave the desktop strip at the left and/or scale the window; `rect_covers_display` then fails, so the fallback misses it, while managed spaces may or may not report type 4. This is SPECULATIVE but unverified; no test covers it.
- `REG-011` (Netflix/Chrome) shows how much user confusion a wrong full-screen decision causes: the pill was hidden because Chrome owned a full-screen Space, and it was interpreted as "media is missing." The detector decides a primary UI affordance.
- `fullscreen.rs` has **one** commit in 513 (`7e70132`, "feat(macos): add zero-polling full-screen Space monitor"). It has never been iterated on.

**Bug class.** A heuristic with no ground truth test; identity assumptions across two Apple APIs; false positives from a broad geometric rule.

**Known bugs.** `REG-011` (full-screen auto-hide hides the pill, user-visible), `REG-028` (auto-hide interacted with prewarm), `REG-140` (display state), `REG-178` (invisible full-screen overlays treated as occupying the screen — placement, but the same "covering window" reasoning).

**Blast radius.** Compact pill visibility, hover-wake policy, and the user's trust that "full-screen auto-hide" means what it says.

**Target design.** A `DisplayWorld` (§7.2) that produces one revisioned snapshot. Keep the two sources but:
1. **Prove identity:** at startup, log the SkyLight identifier and ColorSync UUID for every display; if they differ, map by `CGDirectDisplayID` via `CGSCopyManagedDisplaySpaces`'s display dictionary (it often carries a display ID) or the screen's frame, not by string equality.
2. **Fallback requires the frontmost app:** accept a borderless full-screen window only when its owner is the frontmost application (or when there is exactly one covering window and no menu-bar-visible frame inset). Exclude windows whose frame equals `visibleFrame` (a maximized window), not just smaller ones.
3. **Detect menu-bar auto-hide:** read `_HIHideMenuBar`/`AppleMenuBarVisibleInFullscreen` (private, or compare `visibleFrame == frame`) and require the covering window to be on the active Space at layer 0 with no titlebar owner.
4. **Stage Manager:** expose `StageManagerEnabled` in the snapshot; when on, prefer managed Spaces and never infer full screen from a window frame.
5. **Revision + log:** `DisplaySnapshot { revision, displays, active, fullscreen }`, one `diag::log("display", ...)` line per change with UUIDs, source (space/window), and the auto-hide decision.
6. Coalesce the three notifications into one query per run-loop turn and cache `pid → bundle` within a query.

**Estimated effect.** ~150 lines rewritten in the fallback, ~80 added for identity/logging, ~50 deleted by merging observers; one class of false positives removed; the detector becomes diagnosable. Migration risk: medium; gate behind a snapshot diff test with recorded fixtures from a Mac.

**How to verify.** A live matrix on one Mac: native full-screen (Safari, a game), Split View, Stage Manager on/off, menu bar auto-hide on/off, two displays, disconnect/reconnect. Assert state transitions and pill visibility. Record the raw SkyLight dictionaries as fixtures and replay them in a unit test. This is the missing seam.

---

### 07-F5 — Settings hover suspension keys off key-window, not app frontmost; menus and sheets re-arm the notch

**Severity: P2** (contained but user-visible over Settings).

**Evidence (READ).**
- `on_focus_change(true/false)` is wired to `windowDidBecomeKey`/`windowDidResignKey` (`settings_window.rs:625-667`) and dispatches `SettingsOpened`/`SettingsClosed` (`main.rs:1397-1409`).
- The machine's `settings_open` is the single predicate that disables the hover monitor (`machine.rs:480-493, 596-614`).
- A non-activating panel resigns key for many reasons other than an app switch: a sheet attached to it, the status-item menu, another Glance panel (Quick Look), a system overlay, or the user clicking another app. The handler treats **all** of them as "Settings is no longer frontmost". `main.rs:1398-1400` names "another app, the menu bar, a sheet closing"; `REG-027` was fixed by this broadening.
- Consequence: while Settings is still the user's active window, opening a sheet/menu (or any key transfer) dispatches `SettingsClosed`, `settings_open = false`, and re-arms the monitor (`machine.rs:1917-1935`). Moving the pointer to the top edge can then expand the notch over the Settings UI.
- `REG-027` was fixed by treating losing key as "no longer frontmost-modal" — the comment says "another app, the menu bar, a **sheet closing**" (`main.rs:1398-1400`). The fix conflated "Settings lost key" with "Settings is no longer frontmost".
- Test `settings_hover_protocol_live.rs:167-194` asserts exactly this behavior: `resignKeyWindow()` must report `on_focus_change(false)`. It does not assert that the notch must stay quiet while the menu is open.

**Bug class.** A boolean proxy (`isKeyWindow`) used for an app-level truth (`frontmost/active`). Menu tracking makes them diverge routinely.

**Known bugs.** `REG-027` (the overcorrection), `REG-026` (close path), `REG-029` (transition re-arms).

**Blast radius.** Settings users who open any popup while the notch is hover-armed. The notch can expand over the open menu, stealing the click / obscuring the control.

**Target design.** One `SettingsPresence` fact derived from `NSWorkspace.frontmostApplication == Glance` and the Settings window's visibility, not key status. Keep key status only to decide first responder. The machine gets `SettingsFrontmost(bool)` rather than `SettingsOpened/Closed`; hide/show of the window is a separate event. A menu open must not change it.

**Estimated effect.** ~30 lines in `settings_window.rs`, ~20 in `machine.rs`; removes the `SettingsOpened`/`Closed` overloading. Migration risk: low-medium (Settings hover tests change).

**How to verify.** Live: open Settings, open the status-item menu (or a sheet) while Settings remains the active window, move the pointer to the top edge, assert the notch does not expand; close the menu/sheet, assert it does. Add to `settings_hover_protocol_live.rs`.

---

### 07-F6 — The 120 Hz `Regions` pointer poll still runs for the expanded notch

**Severity: P2** (performance and the explicit target in #70).

**Evidence (READ / MEASURED).**
- `expand()` emits `SetOverlayInput(OverlayInputMode::Regions)` (`machine.rs:2197`); `on_pointer_entered` emits it for `CompactPill` (`machine.rs:1117-1119`); `PlatformCommand::SetOverlayInput` documents "None in Dormant eliminates 120 Hz poll" (`core/platform.rs:308`).
- Rune's `needs_poll` is true when `input == Regions` and regions are non-empty (`rune@.../platform/macos/pointer.rs:133-136`); `rearm_poll` schedules `now + 1/120 s` (`:154-156`); the deadline is chained into the event loop's `wake_deadline` (`rune@.../overlay/any_host.rs:57-64`), so the process wakes at 120 Hz for as long as the expanded notch is visible.
- `REG-021` measured the same mechanism on the idle pill: "307 wakes in 3 s, ~1% CPU"; the fix made the idle pill `OverlayInput::None` (`machine.rs:2279-2291`). The expanded and pointer-inside paths were not changed.
- While `Regions` is active, Rune also installs a global + local `NSEvent` monitor whose handler calls `wake()` on every mouse move (`rune@.../platform/macos/pointer.rs:261-299`). So an expanded notch has both a 120 Hz timer and per-move wakes, only to decide whether to flip `ignoresMouseEvents`.
- The hover itself is already tracked by Rune element hover (C) and the machine; the poll exists solely for the **whole-window click-through flip**.

**Bug class.** Two mechanisms for one decision (timer + event), with the timer kept because the window-level input flag cannot be per-pixel. It is a workaround for a window-shape problem.

**Known bugs.** `REG-021`, `REG-022`.

**Blast radius.** CPU/wakeups during every notch interaction; violates the #70 acceptance criterion "never pointer polling" and "zero wakes while idle" (the latter is met only for the idle compact state). It also adds up to 8.3 ms of latency to a click at a shape boundary.

**Target design.** Make the input window equal the visible input shape (or use a dedicated input window whose frame is the union of the current hit regions) so `ignoresMouseEvents` can stay false while visible and true while hidden. Then delete `OverlayInput::Regions`, the poll, the ignore flip and the monitor pair. Rune already publishes hit regions (`set_regions`); Glance can publish the shape from the same layout pass. For the expanded card, the bounding box is 640×190 (rounded corners are the only transparent input); for the compact pill, 460×38. The 680×220 canvas remains the drawing window and is mouse-ignoring. Two windows, one of which is input-only and exactly shaped, is the standard notch pattern and is what the native v1.4 shell should do too (#70).

**Estimated effect.** Removes 120 wakes/s per visible second, ~1% CPU during interaction (measured for the same poll), and up to 8 ms click latency; ~100 lines of Rune-side behavior no longer needed; Glance-side `SetOverlayInput`/`OverlayInputMode` deletions ~40 lines. Migration risk: medium (input window plumbing); test with the click-through matrix.

**How to verify.** A wake-count gate: while the notch is expanded and the pointer is stationary, `powermetrics`/`sample` wakeups must stay at baseline; a click 1 pt outside the card must reach the app underneath (Settings or a test peer); a click inside must reach Glance.

---

### 07-F7 — Panic containment is three mechanisms; most blocks swallow silently, and the log is invisible

**Severity: P2** (a contained panic becomes a silent bug; an unguarded block can abort).

**Evidence (READ / MEASURED).**
- `objc_guard::guarded` catches, logs to `eprintln!`, and calls `settings_window::note_contained_panic()` (`objc_guard.rs:12-35`). `eprintln!` goes to stderr; a Finder-launched `.app` has no stderr. It does not use `glance_core::diag::log`, so nothing lands in `Glance.log`.
- Inventory: **23 `define_class!` classes, 119 `#[unsafe(method` methods**. 102 method bodies call `objc_guard::guarded`/`guarded_void` (including the imported alias in `drop.rs`); 2 use bare `std::panic::catch_unwind` (tray `onMenuAction:` `tray.rs:65-77`; airdrop `sharingServicePicker:didChooseSharingService:` `airdrop.rs:290-319`); the remaining 15 are trivial accessors (`canBecomeKeyWindow`, `hitTest:` returning null, `isOpaque`, `validateMenuItem:`, `wantsUpdateLayer`, `wantsPeriodicDraggingUpdates`, `isFlipped`) with no Rust state. Coverage is better than expected **for class methods**; the hole is blocks and scheduling helpers.
- **23 `RcBlock::new` sites.** Notification/monitor blocks in `display.rs:179-189`, `fullscreen.rs:685-712`, `hover.rs:492-544`, `focus.rs:53-62`, `battery.rs:292/201`, `calendar.rs:202/356/392/674`, `media.rs:523`, `shelf.rs:363`, `quicklook.rs:486/505`, `airdrop.rs:297/348` all use bare `catch_unwind` with a comment and **no log**. Only `objc_guard::guarded` logs.
- **Unguarded main-queue helpers:** `schedule_main_unsend` (`settings_window.rs:4260-4270`), `schedule_main` (`:4272-4282`), `qa_schedule_main` (`:5065-5075`), `hover::schedule_injected_pointer` (`hover.rs:576-581`), `window::schedule_overlay_mouse` (`window.rs:279-295`). Each executes an arbitrary Rust closure from an `extern "C"` block with no `catch_unwind`. A panic there unwinds into AppKit (UB/abort); the release profile deliberately uses `panic = "unwind"` (`Cargo.toml:58-62`) so the guard can work — but these helpers bypass it.
- The release profile comment says `panic = "abort"` would make every guard inert; the profile is correct. The gap is coverage, not configuration.
- `objc_guard` couples every panic (including hover/display) to a Settings counter (`objc_guard.rs:34`), so a notch panic increments a Settings-only metric and is otherwise invisible.

**Bug class.** Safety mechanism applied by convention; silent failure. A panic in a hover callback looks like "hover stopped working" with no evidence, which is exactly the class the user complained about (#82).

**Known bugs.** `REG-060/061/062` (guarded panics), `REG-143/144/145` (honor AppKit panic guards and close failed builds), `REG-030` (synthetic event abort). The guard module exists because of real aborts.

**Blast radius.** Any callback in the product. The worst case is a `schedule_main` closure panic at an arbitrary time (abort), the common case is a silently dead feature.

**Target design.** One `guard` helper used by every boundary:
```rust
pub fn block<F>(label: &'static str, f: F) -> RcBlock<dyn Fn()> // wraps catch_unwind + diag::log
pub fn guarded_main(label: &'static str, work: impl FnOnce()) // used by schedule_main*
```
Add a source-scrape regression test (the repo already does this, e.g. `regression_guards.rs:859`) that every `#[unsafe(method` body either contains `guarded`/`guarded_void` or names itself in a static allowlist of pure accessors (`isFlipped`, `isOpaque`, `hitTest` returning null, `validateMenuItem`). Change `log_panic` to `diag::log("panic", format!("callback={label} {message}"))` plus the existing stderr line. Make `guarded` not know about Settings.

**Estimated effect.** ~15 call sites switched to `guarded`; 5 helpers wrapped; one regression guard. No behavior change on the happy path. Migration risk: low.

**How to verify.** A test that panics inside each helper and asserts the process survives and a `Glance.log` line exists; the source-scrape test; a gate assertion that `contained_panic` count is zero after the final run.

---

### 07-F8 — Test seams ship in the product, and the E2E suite bypasses the real input policy

**Severity: P2** (the shipped code is not the tested code; unsafe surface in release).

**Evidence (READ / MEASURED).**
- `crates/glance-macos/src/window.rs` is 586 lines; roughly 190 are test-only APIs compiled unconditionally: `capture_window_png` (`:94-127`, deprecated `CGWindowListCreateImage`, needs Screen Recording), `overlay_window_status` (`:160-170`), `send_overlay_mouse` (`:198-265`), `schedule_overlay_mouse` (`:279-295`), `send_overlay_key` (`:298-353`), `move_window_by` (`:82-92`). They are used by `crates/glance-app/src/live_e2e.rs` (1,393 lines, `mod live_e2e` at `main.rs:13`), which is compiled into the shipping binary.
- `send_overlay_mouse` delivers an `NSEvent` **directly to the view's responder methods** with `msg_send![view, mouseMoved: event]` (`window.rs:254-262`). It bypasses `ignoresMouseEvents`, the panel's `sendEvent:`, `acceptsFirstMouse:`, winit's tracking rect, and Rune's pointer poll. The E2E test `notch_mouse_events.rs` therefore proves only that the Rune dispatch is re-entrancy-safe, not that a real click reaches or passes through the notch.
- `live_window.rs` asserts `window_ignores_mouse().is_some()` (`:25`) but never asserts its value; the visible click-through contract is untested.
- `precreate_shell_on_hover()` is called on **every** edge event (`main.rs:3207-3212`), and re-reads the environment + argv on every call (`settings_window.rs:4157-4162`). It is gated by `GLANCE_SETTINGS_SHELL=hover` and only precreates the shell, but it is a test hook in the hot path.
- `notch_config_with_env_overrides` lets `GLANCE_HOVER_DELAY_MS`/`GLANCE_DEEP_DORMANT_MS` override production config unconditionally (`main.rs:160-175`).
- The live driver normally **skips** the global edge monitor (`main.rs:3197-3203`), so the real hover integration is only exercised by the opt-in `wake_live.rs` (2 minutes, real cursor warps).

**Bug class.** Test-only code paths and synthetic events that do not reproduce the OS decision. It also grows the release binary and the unsafe surface.

**Known bugs.** `REG-030` (synthetic mouseEntered factory), `REG-103` (pixel tests measured after forced redraw hid the real bug), `REG-130` (synthetic AirDrop host asserted instead of the real path), `REG-173` (AppKit coalesced mouseMoved; harness cursor state). The repo has repeatedly paid for synthetic tests that diverged from reality.

**Blast radius.** Confidence in click-through, first-click, and hover; release size; the inability to catch a regression in `ignoresMouseEvents` or `acceptsFirstMouse`.

**Target design.** Move `window.rs` test APIs and `live_e2e.rs` behind a `qa` feature or a separate `glance-testkit` crate that links the product as a library; the shipping app should expose only `enable_settings_window_movement`, `pin_overlay_first_mouse`, and `deactivate_glance`. Add one real-input live test for the notch: warp/click with `CGEvent` (like `wake_live.rs` already does) at (inside pill, wing, 1 pt outside, 20 pt below), and assert both the Glance phase and that a peer app received the outside click. No synthetic `msg_send` in that test.

**Estimated effect.** ~190 lines removed from product `window.rs`, ~1,390 lines of `live_e2e` moved out of the release binary; one new live test; a smaller unsafe surface. Migration risk: medium (build feature plumbing), but mechanical.

**How to verify.** `nm`/`strings` on the release binary must not contain `GlanceFirstMouse`-adjacent test symbols or the live-e2e CLI; the real-input test must pass on the Mac; the release gate runs it.

---

### 07-F9 — Duplicate display observers, initial/live state races, and silently dropped updates

**Severity: P2** (stale auto-hide/target, hard to reproduce).

**Evidence (READ / INFERRED).**
- Two independent observers subscribe to `NSApplicationDidChangeScreenParametersNotification`: `DisplayObserver` (`display.rs:167-216`) and `FullscreenMonitor`'s `screen_token` (`fullscreen.rs:734-739`). On one display change, `connected_displays` runs twice and the full-screen query runs once, each on the main thread.
- `FullscreenMonitor` stores `last_states` and `last_active_uuid` (`fullscreen.rs:620-651`); the machine stores `fullscreen_states` and `active_display_uuid_hint` (`machine.rs:156`, `~450`); `main.rs` also carries `initial_fullscreen_states` and `initial_active_display_uuid`. Three copies, each with a different invalidation.
- The monitor is installed at `main.rs:3271-3283` and captures its initial snapshot there; the command sink is installed only at `3370-3382`, and the initial snapshot is replayed at `2048-2066`. A notification that fires in that window updates the machine with **no sink** (effects dropped), then the stale initial snapshot is replayed over it.
- `FullscreenMonitor`'s block does `shared.try_borrow_mut().ok()` (`fullscreen.rs:689-693`). If the state is already borrowed (a re-entrant notification), the update is **silently discarded**; there is no re-query. The same `try_borrow_mut` pattern exists in `airdrop` and `settings_window` for quicklook, but here the consequence is a permanent stale full-screen state until the next notification.
- `on_active_display_changed` returns early when `connected_displays` is empty (`machine.rs:890-892`); the hint is stored, but no reconcile. On startup this is fine because `set_displays` follows; during a transient it can miss a target move.
- `current_active_display_uuid()` is read from `NSScreen.mainScreen` (`display.rs:129-140`), whose documented meaning is "screen with the key window, else the menu-bar screen", not "screen the user last clicked". Clicking a window on another display of the same app posts none of the three observed notifications, so the hint can be stale. This is a correctness gap for `auto_switch_display` (the default has no preferred display, so it rarely matters; users who pin a display and rely on fallback do hit it).

**Bug class.** Multiple observers of one truth, snapshot replay races, and `try_borrow` loss.

**Known bugs.** `REG-140` (display disconnect/rearrange), `REG-029` (duplicate arm), `REG-011` (full-screen policy), `REG-173` (coalesced pointer events).

**Blast radius.** Auto-hide, display fallback, Settings display list, hover geometry after a screen change.

**Target design.** A single `DisplayWorld` owner (§7.2) that owns all three observers, coalesces them into one revisioned `DisplaySnapshot`, publishes the snapshot **after** the sink exists (or buffers deltas until a sink is attached), and never drops an update on a borrow: use a `Cell<Option<Update>>` pending slot, or schedule the query for the next run-loop turn. Record the active display on `LeftMouseDown` (the global monitor already sees every click) and re-read on the next turn; this covers same-app cross-display clicks without polling.

**Estimated effect.** Two observers → one; three copies → one; ~120 lines deleted; the startup race and the silent drop disappear. Migration risk: medium (one new module, output-compatible events).

**How to verify.** A pure `DisplayWorld` test with out-of-order notifications and a sink attached late; a live test: start on the built-in, drag the key window to the external, assert the active display and fallback target; a test that a re-entrant notification during a query is re-queried rather than dropped.

---

### 07-F10 — Observability: hover is logged, everything else is not

**Severity: P2** (a user report in the biggest half of this area cannot be diagnosed).

**Evidence (READ).**
- Hover has an excellent bounded log: `crates/glance-app/src/hover_log.rs` writes one line per decision (`t=… source=… decision=… reason=…`), 256 KiB rotation, 5,000 lines/process, off-main writer (`hover_log.rs:1-120`); the machine emits 16 `hover_trace` sites (`machine.rs`).
- Display, full-screen and active-display changes emit **no** log. `diag::log` is used only by the calendar worker and calendar config (`rg "diag::log"` — 20+ hits, all `calendar`), plus `machine.rs:675/691/2022`. There is no `display:` or `fullscreen:` line.
- `Glance.log` is initialized in `main()` (`main.rs:7231`), so the facility exists; the area simply does not use it.
- Contained panics go to `eprintln!` only (`objc_guard.rs:33`), as above.
- There is no revision/sequence id for display snapshots, so even if a user sends a log, correlating a hide with a Space change is guesswork.

**Bug class.** Missing evidence for exactly the flows that cannot be reproduced in a unit test.

**Known bugs.** `REG-011` (user-visible auto-hide surprise), `REG-140` (display), `REG-028` (auto-hide/hover interaction). None would have a log trail.

**Blast radius.** Every future "the notch disappeared / didn't hide / moved to the wrong screen" report.

**Target design.** One `diag::log("display", ...)` line per `DisplaySnapshot` revision:
```
t=… display: rev=12 reason=screen-params displays=2 active=UUID-A target=UUID-A
 fs=[UUID-A:any_app:bundle] hide=now_playing_only auto_hidden=false source=spaces
```
And one `panic:` line per contained panic with the callback label. Rate-limit to changes only (already the shape). Keep `hover.log` as the high-frequency interaction log.

**Estimated effect.** ~40 lines; turns three support questions into one grep. Migration risk: none.

**How to verify.** A live test asserts one line per state change and no line when a notification carries no change (the monitor already diffs).

---

### 07-F11 — Three different meanings of "active display"; two config structs; a dead policy field

**Severity: P3** (naming/domain debt that causes misreads and future bugs).

**Evidence (READ).**
- `crates/glance-macos/src/display.rs:127-140` `active_display_uuid()` = `NSScreen.mainScreen` (key window's screen, else menu-bar screen).
- `machine.rs:440` `active_display()` = the **selected target** display (preferred/primary/fallback). It is used for full-screen auto-hide and geometry.
- `machine.rs:156` `active_display_uuid_hint` = the **focused** display used only for fallback selection.
- `DisplaySelection::Fallback` doc says "the active display" meaning the focused one (`core/display.rs:392-395`).
- `should_auto_hide_for_fullscreen(policy, active_display_uuid, …)` is passed the **target** UUID (`machine.rs:466-471`) but its parameter name says active (`core/display.rs:481-485`). This auditor initially misread the behavior because of it; a maintainer will too.
- `NotchConfig` (`machine.rs:60-82`) and `AppConfig` (`config.rs`) both carry hover/leave/deep-dormant timing. `hover_wake_in_fullscreen` exists only in `NotchConfig` and is hard-coded `true` (`config.rs:129`); it is not persisted, not in Settings, and the comment says "flip this one flag" (a source edit). It exists to make tests express a policy that the product never varies.
- `DisplayGeometry.scale` is populated (`display.rs:83, 105`) but never read anywhere in product code (MEASURED: `rg "\.scale\b"` finds only scene/test values). Dead field.

**Bug class.** Ambiguous domain vocabulary and dead configuration; small today, but it is how a future change hides the pill on the wrong screen.

**Target design.** Rename to `target_display` (where the overlay is), `focused_display` (where the user's key window is), and `cursor_display` (where the pointer is, if ever needed). Rename the policy parameter. Delete `hover_wake_in_fullscreen` and the `NotchConfig` copy of persisted timings; derive `NotchConfig` from `AppConfig` at the edge. Delete or use `scale`.

**Estimated effect.** ~30 renames, ~10 lines deleted; no behavior change. Migration risk: low.

**How to verify.** Compile; existing display-selection tests must pass unchanged after the rename.

---

### 07-F12 — Collapse dead zone: the passive monitor is re-armed only after the spring, then debounced twice

**Severity: P3** (latency, not correctness).

**Evidence (READ / INFERRED).**
- `collapse_from_expanded` → `enter_warm_dormant` / `enter_compact_pill` emits `SetPassiveEdgeMonitor { enabled: true }` (`machine.rs:2286, 2322`).
- The Rune shell **defers** that command during collapse: `defer_during_collapse` includes `SetPassiveEdgeMonitor { enabled: true }` (`notch_shell.rs:1130-1138`), and it is flushed only after the shrink settles.
- During the collapse the silhouette is not `.hit()` (`notch_shell.rs:1657-1673`), so the view hover cannot detect a re-entry either.
- When the monitor finally arms with the cursor inside, it emits `Armed { pointer_inside: true }`; the machine waits `SYNTHETIC_HOVER_DEBOUNCE` 120 ms, then `hover_delay` 100 ms (`machine.rs:1020-1045, 2473-2481`). The user who moves back during a 300–400 ms collapse waits up to ~220 ms after the animation, on top of the animation.
- This is a direct consequence of F1 (arm/disarm + reset), not a tuning error; fixing F1 removes it.

**Bug class.** Presence blackout during an animation.

**Target design.** Covered by F1: the monitor never disables, so there is no re-arm and no debounce; a re-entry during the collapse is a normal `Entered` against the current shape and can either cancel the collapse or be ignored until it completes, deterministically.

**Estimated effect.** Removes up to ~220 ms of perceived reopen latency after every collapse and one deferred input command; ~20 lines deleted with F1. Migration risk: folded into F1.

**How to verify.** A frame-trace test: start collapse, move into the band at 100 ms, assert `expanded` is restored within `hover_delay` (not `hover_delay + 120 ms` + animation).

---

### 07-F13 — Global monitor cost, duplicate screen work, and query cost on every app activation

**Severity: P3** (small but real idle/wake cost; measured indirectly).

**Evidence (READ / INFERRED).**
- The Glance global monitor receives **every** `MouseMoved`/drag/click in the session while dormant/compact (`hover.rs:546-551`). The handler runs `NSEvent::mouseLocation` + float comparisons and returns `None` outside the band (`hover.rs:499-535`); no allocation, but the main run loop is woken for every pointer move, not only near the notch. The module doc's "zero polling wakeups when the cursor is stationary or outside" (`hover.rs:5-7`) is true for **timers**, not for **run-loop wakes**; a moving cursor anywhere wakes the process.
- `query_with_skylight` runs on every `NSWorkspaceDidActivateApplicationNotification` (`fullscreen.rs:728-733`), i.e. on every app switch, including Glance's own Settings open/close. Each query enumerates all on-screen windows (`CGWindowListCopyWindowInfo`), parses JSON-like CF dictionaries, creates a `CFString` per key lookup, and calls `NSRunningApplication` per PID.
- Both `DisplayObserver` and `FullscreenMonitor` query displays on the same screen notification (F9), doubling that work.
- `REG-021` measured 307 wakes/3 s and ~1% CPU for the 120 Hz poll; the always-on monitor's per-move cost was never measured separately. Idle CPU 0.02–0.18% is consistent with a stationary cursor.

**Bug class.** Unbounded ambient work that only shows up on busy input or slow machines.

**Target design.** F1's `InputHub` can throttle by display: it still receives all moves (AppKit gives no spatial filter), but it should do the cheapest possible rejection (one rect compare) and never call `mouseLocation` twice. F9's DisplayWorld coalesces the screen notification and caches `pid → bundle` per query. If `CGWindowListCopyWindowInfo` ever exceeds a budget, move the query to a serial background queue and publish a snapshot (the parser is pure and `Send`).

**Estimated effect.** ~1–2 ms less main-thread work per app switch; one fewer query per screen change; no measurable idle MB change. Migration risk: low.

**How to verify.** `sample`/Instruments on a Mac during 100 app switches and a 10 s pointer sweep; compare p99 main-thread stalls and wake counts.

---

### 07-F14 — QA activation APIs are product exports; env vars can change activation policy

**Severity: P3** (loaded gun, currently un-fired).

**Evidence (READ).**
- `focus::activate_bundle(bundle_id)` is a public product function that activates any running app (`focus.rs:127-140`). It is used only by gate/harness code (`main.rs:6088, 6826, 7137, 7157`), but it ships.
- `settings_window::qa_activate_app` calls `activateWithOptions(ActivateAllWindows | ActivateIgnoringOtherApps)` (`settings_window.rs:4320-4348`); it is public and only named `qa_`.
- `GLANCE_SETTINGS_ACTIVATION_DEBUG=immediate|after-menu` switches the activation mode at runtime (`settings_window.rs:342-353`), and `Immediate` calls `activateIgnoringOtherApps(true)` (`focus.rs:148-156`). Any process environment can enable focus-stealing behavior.
- `deactivate_glance` is exported and used only by `live_e2e` (`window.rs:152-157`).

**Bug class.** Test/QA powers reachable from product code paths.

**Target design.** Put `activate_bundle`, `qa_activate_app`, `deactivate_glance`, and the activation debug switch behind `#[cfg(feature = "qa")]`; make `activate_settings_app` take a `UserGesture` token (F3). The release binary should not contain a generic "activate another app" function.

**Estimated effect.** ~60 lines moved behind a feature; smaller audit surface. Migration risk: low.

**How to verify.** `nm` on the release binary; a compile-fail test for the token.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| "Pointer is inside the notch" | `hover.rs:pointer_inside`, `machine.rs:hovered`, `machine.rs:pointer_inside`, Rune `PointerState.inside` (`pointer.rs:43`), winit tracking rect, Rune element hover | Stale fence / dead hover (REG-024/025), double entry, hotkey leaking | One `PresenceTracker` with one `inside`; consumers read it, never copy it |
| Dismissal fence | `machine.rs:dismissed` (12 writes), tracker `pointer_inside` reset, `Armed` snapshot | Fence latches with pointer away (REG-025), blocks next open | Remove fence; delta tracking gives it for free |
| Compact pill input shape | `core/display.rs:compact_pill_rect` (460×52), `NotchDimensions::compact_pill` (460×38), Rune element bounds, `hover.rs:contains_point` (+2/+4 pt), UI `SetPassiveEdgeFocus` | Wings dead (REG-022, F2), invisible wake band, click mismatch | Shell publishes exact hit regions; input derives from them |
| Focus rect survives resync | `machine.rs:compact_pill_focus_rect` producer, `hover.rs:set_displays` clearer, `machine.rs:1929` Settings restore, `machine.rs:954` target restore | F2: wings dead after plugging a display | Never store it; re-derive from phase/geometry each time |
| Hover monitor enabled | `machine.rs:hover_wake_allowed` + `enforce_hover_wake` (only two commands), `settings_open`, `display_suspended`, UI defer list | Monitor armed under Settings/fullscreen (REG-029), dead zone (F12) | No enable bit; hub always on, core gates the reveal |
| Settings is "frontmost-modal" | `NSApp.isActive`, `NSWindow.isKeyWindow`, `machine.settings_open`, `on_focus_change`, explicit `SettingsOpened` | Notch opens over a Settings menu (F5) | `SettingsFrontmost(bool)` from `frontmostApplication` |
| Focus restore target valid | `focus::SESSION.previous`, pid+bundle check, `NSApplicationDidResignActive` | Activates wrong app (F3) | `ActivationLedger` + frontmost-at-close check |
| Active display | `display.rs:active_display_uuid` (mainScreen), `machine.active_display_uuid_hint`, `machine.active_display` (target), `FullscreenMonitor.last_active_uuid`, `main.initial_active_display_uuid` | Fallback targets stale display; auto-hide wrong screen | `DisplayWorld` one snapshot: `focused`, `target`, `cursor` |
| Full-screen states | `FullscreenMonitor.last_states`, `machine.fullscreen_states`, `main.initial_fullscreen_states` | Stale hide/show; startup replay (F9) | One revisioned snapshot; deltas only from it |
| Display list/geometry | `machine.connected_displays`, `machine.active_display`, `hover.displays`, `FullscreenMonitor` query, Settings model `displays`, Rune panel target | Stale geometry, wrong notch size, hover rect on missing screen (REG-140) | One `DisplayWorld` revision; consumers store an id, not a copy |
| Display UUID identity | ColorSync `display_uuid`, SkyLight `Display Identifier`, Settings `preferred_display_uuid`, fullscreen states | Auto-hide never matches (F4) | Validate at startup; map by display id if formats differ |
| Hover-scoped `Cmd+V` | `machine.pointer_inside`, `phase == Expanded`, `shelf_paste_shortcut_registered`, backend token, `sync_shelf_paste_shortcut` (4 callers) | Chord leaks (REG-047), paste dead | One `sync` on every presence/phase change, plus Drop in the backend (already good) |
| Overlay keys | `KeyPolicy::Explicit`, `request_keys` only from Shelf, BackgroundMode filter, `ReleaseOverlayKeys` on 7 paths | Focus stolen (ADR 0003) | Token-gated command; the machine cannot emit Request without an explicit gesture |
| Animation input gate | UI `defer_during_collapse`, `collapsing` disables `.hit()`, monitor arm | Dead zone (F12) | No deferred input commands |
| Full-screen policy | `AppConfig.fullscreen_auto_hide`, `hover_wake_in_fullscreen` (hard-coded true), `should_auto_hide_for_fullscreen`, `synthetic_hover_allowed` | Two different "should the pill be quiet" answers | One policy enum + one predicate |
| Notch/pill dimensions | `NotchDimensions` constants, core wake band constants, theme radii, UI canvas | Visual/input mismatch | Single derived geometry (already close; publish hit rects) |

## 4. State inventory

| State | Owner | Duplicated/derived in | Invalidation story | Risk |
|---|---|---|---|---|
| `pointer_inside` | `PassiveEdgeTracker` | machine `pointer_inside`, Rune `PointerState.inside`, winit view | Reset on `set_displays`/`set_enabled`/`sync_*`, `Armed` replay | High (F1/F2) |
| `hovered` | `NotchMachine` | — (also set by paste/drop) | 20 writes; cleared on phase transitions | High |
| `dismissed` | `NotchMachine` | — | cleared by leave, outside re-arm, Settings close | High (REG-024/025) |
| `focus_rect` | `PassiveEdgeTracker` | `compact_pill_rect` in core; Rune layout | set on compact enter/target change/Settings close; cleared on any `set_displays` | High (F2) |
| Monitor enabled | `GlobalEdgeMonitor.token` | machine `SetPassiveEdgeMonitor` effects, UI defer list, `settings_open`, `display_suspended` | explicit arm/disarm from ~8 paths | High (REG-029) |
| Rune `OverlayInput` | Rune `PointerState.input` + regions | machine `SetOverlayInput` | phase transitions; idle pill None, expanded Regions | Medium (F6) |
| Panel key admission | Rune `KeyGate.requested` | machine `RequestOverlayKeys`/`Release` | request/release/hide/AppKit resign | Medium (good design) |
| `settings_open` | `NotchMachine` | Settings window existence, key status, `on_focus_change`, explicit open | explicit `SettingsOpened` + key notifications | High (F5) |
| Focus session | `focus::SESSION` (thread-local) | `NSApp.isActive`, frontmost app | resign-active only; no activation-taken flag | High (F3) |
| `active_display` (target) | `NotchMachine` | Rune panel target, Settings selection, `FakePlatform` | reconcile on displays/active/config | Medium |
| `active_display_uuid_hint` | `NotchMachine` | `FullscreenMonitor.last_active_uuid`, `main.initial_active_display_uuid` | notification only; same-app cross-display click missed | Medium (F9) |
| `fullscreen_states` | `NotchMachine` | monitor `last_states`, `initial_states` | monitor diff; dropped on borrow | Medium (F9) |
| `connected_displays` | `NotchMachine` | `hover.displays`, Rune, Settings model, `initial_displays` | screen notification | Medium |
| `preferred_display_uuid` | `AppConfig` | Settings model, machine | config save; case-insensitive compare | Low |
| Shelf paste registration | `machine.shelf_paste_shortcut_registered` | `main.SHELF_PASTE_SHORTCUT_REGISTERED` AtomicBool, backend token | register/unregister commands; sticky failure | Medium (two flags) |
| Contained panic count | `settings_window.CONTAINED_PANICS` | `objc_guard` writes it for every subsystem | never reset | Low (wrong owner, F7) |
| Hover trace ring | `NotchShellState.wake_trace` | — | 16 samples, reset on park | Low |

## 5. Performance & memory notes for this area

**Hot paths.**
- `PassiveEdgeTracker::on_mouse_moved_*`: a few float compares and one `Rect` construction; no allocation (MEASURED by reading `hover.rs:159-279`). Runs per mouse move while dormant/compact.
- Rune's `Regions` poll: 120 Hz on the main thread, each tick reads `NSEvent::mouseLocation`, `pressedMouseButtons`, `panel.frame`, compares regions, possibly flips `ignoresMouseEvents` (`rune@.../pointer.rs:160-175, 207-227`). Measured class: 307 wakes/3 s, ~1% CPU (REG-021).
- Full-screen query: `CGWindowListCopyWindowInfo` + CF dictionary walk + `NSRunningApplication` per covering PID on every app activation (`fullscreen.rs:494-597`). No measurement; estimated 0.5–3 ms per switch on a 100-window session (INFERRED).
- Display query: `NSScreen.screens` + `CGDisplayCreateUUIDFromDisplayID` per screen + an `NSString` key per screen per event (`display.rs:51-114`). Microseconds; called twice per screen notification (F9).

**Timers/wakes.**
- Glance's own area has **zero periodic timers** (hover, display, fullscreen are event-driven). The machine has one-shot `HoverEnter`, `SyntheticHoverEnter`, `HoverLeave`, `DeepDormant`, `GpuRelease` and `Preview` timers, all attempt-fenced and cancelled on transitions (`machine.rs:2399-2525`).
- The only periodic work is Rune's 120 Hz poll while `Regions` is active (F6). Idle compact is deliberately `None` (REG-021 fix), so a stationary idle pill has no timer; idle CPU 0.02–0.18% is consistent.
- The global monitor wakes the run loop on every mouse move anywhere (F13); no timer, but not "zero wakeups".

**Wake/timer budget.**

| Source | Cadence | Cost per wake | Active when | Removable? |
|---|---|---|---|---|
| Glance global monitor (`hover.rs`) | per mouse move/drag/click (event) | ~1–2 µs, no alloc | Dormant/compact (most of the day) | No; but should be the single monitor |
| Rune 120 Hz Regions poll | 8.3 ms timer | `mouseLocation` + `pressedMouseButtons` + frame + region scan; ~1% CPU measured class | Expanded, or compact with pointer inside | Yes (F6) |
| Rune global+local pointer monitors | per mouse move/drag | `wake()` + cursor reapply | Same as Regions | Yes (F6) |
| Fullscreen query | per app activation/space/screen change | 0.5–3 ms estimated (CF walk) | Whole session | No; can coalesce/cache |
| Display observer | per screen-parameter change | microseconds | Whole session | Merge with above |
| Fullscreen `screen_token` | same notification | second query | Whole session | Merge with above |
| Machine one-shot timers | on interactions | trivial | Hover/deep/release/preview | By design |

The only always-on periodic input cost is the Rune poll; everything else is event-driven. That makes F6 the single performance lever in this area.

**Threads.** All AppKit work is main-thread and gated by `MainThreadMarker`. Worker threads (artwork, thumbnails, telemetry, hover log) only post through `OverlayHandle::update` or a bounded channel. No off-main AppKit call was found in this area (MEASURED by tracing every `MainThreadMarker` and `msg_send` entry).

**Memory.** This area allocates almost nothing at idle: `GlobalEdgeMonitor` holds a `Vec<DisplayGeometry>` and two `NSArray`/`NSPasteboard` handles (`hover.rs:301-312`); `FullscreenMonitor` holds one `CFArray`-free snapshot and three observer tokens (`fullscreen.rs:659-666`); `DisplayObserver` one token; `focus` two thread-locals. Per event, the full-screen query allocates a `Vec<RawWindowInfo>`, a `CFString` per key lookup, and an `NSRunningApplication` per PID; those are transient and bounded by the window count. No MB-scale retention. The 120 Hz poll allocates nothing per tick. This area is not a memory contributor; its cost is wakeups and main-thread latency.

**ObjC/CF lifetimes.** The adapters are careful: `CFRetained::from_raw` for SkyLight (`fullscreen.rs:324-326`), `CFRetained` for ColorSync (`display.rs:43-45`), `autoreleasepool` around `NSRunningApplication` (`fullscreen.rs:477-490`), observer tokens removed in `Drop` (`display.rs:207-216`, `fullscreen.rs:762-774`), monitor token removed in `Drop` (`hover.rs:568-572`). No leak found in this area. `fullscreen_live.rs` checks FDs across 25 cycles (`:73-89`), which is good but does not check CF leaks.

## 6. Testability & observability

**Testable without a real OS today.**
- `PassiveEdgeTracker`: boundary, hysteresis, top-edge clamp, pill wings, drag filter, display retarget (`hover_tracker.rs`, 7 tests; `notch_logic.rs`, 4 tests). This is the best-tested part of the area.
- Full-screen parsers: desktop/full-screen/Split View/`"Main"`, exclusions, merge (`fullscreen_parser.rs`, 3 tests; `notch_logic.rs`, 1 test). Pure and deterministic.
- Display selection/geometry: `display_geometry.rs`, `display_selection.rs`, `multimonitor_fullscreen_bridge.rs` (904 lines, machine-level).
- Focus session rules: `core/focus.rs` tests (one test) and `settings_hover.rs` machine tests; the pure `SettingsFocusSession` itself is barely tested (one identity test, `core/focus.rs:193-204`).
- Hotkey lifecycle: `core/hotkey.rs` 3 tests, `shelf_paste_hotkey.rs` many; live `hotkey_live.rs` gated.

**Not testable today / no seam.**
- The **adapter state** (focus rect loss, monitor enable/disable, initial replay) is invisible to the pure tests. F2 has no test at any level.
- The **real input policy** (click-through, first click, `ignoresMouseEvents` timing) is only covered by synthetic `msg_send` (F8). No test asserts a click outside the shape reaches another app.
- The **real full-screen detector** has no test that a known full-screen app is detected, nor any Stage Manager/menu-bar-auto-hide matrix (F4).
- The **real display observer** has no live disconnect/rearrange test; `display_live.rs` only enumerates and drops the observer.
- The **focus restore** has no live test for close after an app switch; `settings_hover_protocol_live.rs` tests key/resign events, not activation.
- The **guard coverage** has no regression test that every ObjC callback is guarded (F7).
- The **120 Hz poll** has no gate for the expanded state; REG-021 only covers idle compact.
- The **collapse dead zone** has no latency test.

**Missing seam.** A `PlatformBridge`-like injectable `InputHub`/`DisplayWorld` whose OS adapter is a thin, mockable trait:
```rust
trait PointerSource { fn location(&self) -> Point; fn buttons(&self) -> Buttons; }
trait DisplaySource { fn snapshot(&self) -> DisplaySnapshot; }
```
Today the pure tracker is testable but the **wiring** (which command enables what, when) is only testable through the real app. `FakePlatform` records commands but not adapter state, so a command that silently no-ops (monitor None, focus lost) passes.

**What the existing tests actually prove.**

| Test | Proves | Does not prove |
|---|---|---|
| `hover_tracker.rs` (7) | Pure boundary/hysteresis/wing/drag/retarget math | Adapter state retention; real monitor delivery; click policy |
| `fullscreen_parser.rs` (3) + `notch_logic.rs` (1) | Parser behavior on synthetic dictionaries | SkyLight/ColorSync UUID identity; real full-screen detection; Stage Manager |
| `multimonitor_fullscreen_bridge.rs` (904 lines) | Machine-level target/auto-hide policy | The macOS observer that produces the states; race ordering |
| `settings_hover_protocol_live.rs` | Close paths run the callback once; key/resign reports transitions | That key loss is an app switch; focus restore |
| `notch_mouse_events.rs` | Rune dispatch is re-entrant-safe for synthetic `mouseEntered/Exited/moved` | Real AppKit input policy, click-through, first click |
| `live_window.rs` | Frame/visibility/alpha/not-key across phases | `ignores_mouse` value; who receives an outside click |
| `hotkey_live.rs` | Register/unregister/drop lifecycle and focus unchanged | The machine's hover-scoped enable/disable policy |
| `wake_live.rs` | Real HID deep-dormant wake latency p95 | Compact→expanded→compact cycles; display changes; Settings |

This table is the gap list: the pure deciders are well tested, but every adapter state that has produced a field bug is untested.

**What a user bug report can diagnose today.**
- Hover: **yes**, `Logs/hover.log` gives source/decision/reason with millisecond timestamps (`hover_log.rs`), and `GLANCE_WAKE_TRACE` gives six-stage latency (`wake.rs`). This is strong.
- Full-screen/auto-hide: **no**. Nothing records states, active display, target, policy or the decision.
- Display moves: **no**.
- Focus/activation: **no** product log; only gate/harness session logs (`GlanceDev.log`) exist, and the focus A/B `.txt` files are not part of the app.
- Contained panics: **no** (stderr only); `settings_window` has a counter but no sink.
- Click-through: **no** signal at all.

This asymmetry is the area's biggest operational weakness: the cheapest-to-instrument path (hover) is instrumented; the path that decides whether the user sees the notch at all is dark.

**Test matrix to add (concrete).**
1. Adapter model: `DisplayChanged(same target) → focus rect preserved`; `Expanded + pointer outside → collapse → monitor still armed`; `Settings focus bounce → no arm`.
2. Full-screen fixtures: recorded SkyLight dictionaries for native full screen, Split View, Stage Manager on/off, menu bar auto-hide on/off, two displays; assert UUID mapping and `is_fullscreen`.
3. Live click-through: peer app under the notch; click at inside/wing/1 pt outside/20 pt below; assert phase and peer receipt.
4. Live focus: 3-app switch/close matrix in modes A/B; assert frontmost.
5. Wake gate: expanded, stationary pointer, 3 s → wake count delta ≤ small threshold; idle compact already gated by REG-021.
6. Guard scrape: every `#[unsafe(method` body guarded or allowlisted; every `RcBlock` in a notification/monitor path uses `guarded`.

## 7. Target architecture for this area

### 7.1 One input/presence module

Replace `hover.rs`, the `Armed` half of `machine.rs`, `SetPassiveEdgeMonitor`, `SetPassiveEdgeFocus`, `SetOverlayInput` (for the notch), and the Rune view-hover dispatch with:

**Pure core (`glance-core/src/presence.rs`, ~250 lines).**
```rust
pub struct ShapeSet { pub regions: Vec<Rect>, pub leave_slack: f32 } // pill or expanded card
pub struct PresenceState { inside: bool, drag_inside: bool, content_drag: bool }
pub enum PresenceEvent { Moved(Point), Down, Dragged(Point, bool /*valid payload*/), Up, ShapesChanged(ShapeSet) }
pub enum PresenceSignal { Entered, Left, DragEntered, DragLeft, None }

impl PresenceState {
    /// Only source of truth for "pointer on the notch".
    pub fn apply(&mut self, event: PresenceEvent, buttons: Buttons) -> PresenceSignal;
    pub fn inside(&self) -> bool;
}
```
Rules: `inside` is recomputed against the current `ShapeSet` on every move and on `ShapesChanged`; a signal fires only on a real transition. Escape/dismiss does not reset `inside`; it only changes the notch phase, so a parked cursor stays "inside" and cannot re-enter until it leaves — the fence, structurally.

**macOS adapter (`glance-macos/src/input_hub.rs`, ~300 lines).**
- One `NSEvent` global monitor for `MouseMoved|LeftMouseDown|LeftMouseDragged|LeftMouseUp`, installed **once for the process lifetime** (no enable/disable).
- One `NSTrackingArea`/winit view hook only for clicks; hover comes from the monitor.
- Publishes `PresenceSignal` to the overlay; publishes `ShapesChanged` from the shell's current hit regions (Rune already computes them; native v1.4 can use the CA layer path).
- Owns `last_click_display`: on `LeftMouseDown`, re-read `NSScreen.mainScreen` on the next main-queue turn and publish `FocusedDisplayChanged` (fixes the same-app cross-display gap without polling).
- Uses one `guard::block` wrapper for its monitor callback.

**Why this deletes complexity.** The monitor is already cheap and always installed in dormant; making it permanent removes the need to reconstruct state on every transition. The tracker's `inside` becomes the only presence truth, so `Armed`, `sync_initial`, `recheck_focus`, `SYNTHETIC_HOVER_DEBOUNCE`, `dismissed`, and the 120 ms debounce all disappear. The two-behavior `hovered` latch is replaced by explicit `HoldReason { Pointer, Drop, Paste, Preview }` on the machine, each with one add/remove site.

### 7.2 One display world

**`glance-core/src/display.rs`** keeps `Rect`, `DisplayGeometry`, notch/pill geometry, `resolve_target_display`, and `should_auto_hide_for_fullscreen` (rename its parameter to `target_display_uuid`). Add:
```rust
pub struct DisplaySnapshot {
    pub revision: u64,
    pub displays: Vec<DisplayGeometry>,
    pub focused: Option<String>,   // NSScreen.mainScreen
    pub fullscreen: Vec<DisplayFullscreenState>,
}
pub enum DisplayDelta { Displays(Vec<_>), Focused(Option<String>), Fullscreen(Vec<_>) }
```
**`glance-macos/src/display_world.rs` (~430 lines, replacing `display.rs` + the adapter half of `fullscreen.rs`).**
- One owner of the three observers; coalesce to one query per run-loop turn; diff against `last_snapshot`; emit `DisplaySnapshot` (or deltas) with a monotonic revision.
- Buffer updates until a sink is attached (fixes the startup replay race).
- Never drop on a borrow: a `Cell<Option<Pending>>` plus a next-turn re-query.
- `pid → bundle` cache within one query.
- One `diag::log("display", …)` line per revision.
- Keep the pure parsers exactly as they are (they are good); add format validation at construction and a recorded-fixture test suite.

### 7.3 Focus guard

**`glance-macos/src/focus_guard.rs` (~120 lines)** replaces `focus.rs`:
```rust
pub struct ActivationLedger { previous: Option<FrontmostApp>, took_activation: bool }
impl ActivationLedger {
    fn begin(&mut self) -> bool;          // captures frontmost unless it is Glance
    fn note_became_active(&mut self);     // observer
    fn end(&mut self) -> Option<FrontmostApp>; // only if took_activation && Glance still frontmost
}
pub struct UserGesture(());               // constructible only by tray/notch click handlers
pub fn activate_settings(_: &UserGesture) -> bool;
```
- Remove `activate_bundle`/`qa_activate_app`/`deactivate_glance` from the default build (`#[cfg(feature = "qa")]`).
- `end` is the QuickLook pattern: frontmost at close must be Glance, else do nothing.
- One invariant test: for every activation mode, close after a user switch never calls `activateWithOptions`.

### 7.4 One FFI guard

- `objc_guard::guarded`/`guarded_void` becomes the only mechanism; add `guard_block(label, || …) -> RcBlock` and `guard_main(label, work)` for the three `schedule_main*` helpers.
- `log_panic` uses `diag::log("panic", …)` (plus stderr in dev), not just `eprintln`.
- A source-scrape regression test enumerates `#[unsafe(method` and `RcBlock::new` and fails on unguarded bodies outside a static trivial allowlist.
- Move the contained-panic counter to a neutral `diag`/telemetry owner, not `settings_window`.

### 7.5 Before/after estimates

| Metric | Before | After (target) | Basis |
|---|---:|---:|---|
| macOS adapter lines in this area | 2,515 (`hover` 614 + `fullscreen` 788 + `display` 224 + `focus` 224 + `window` 586 + guard 79) | ~1,650 | delete hover arm/disarm + window test APIs + merge display/fullscreen |
| Core presence/display lines | `machine` hover ~280 token-lines + `display` 512 + `focus` 242 | ~250 `presence` + 400 `display` + 120 `focus_guard` | extraction, not net-new behavior |
| Pointer detectors | 5 | 1 tracker + 1 monitor | §1.3 |
| Presence state copies | 6 | 1 (`PresenceState.inside`) | §3 |
| Direct hover-flag writes | 38 | ~8 (HoldReason add/remove) | `rg` count |
| Display observers | 2 for screen params + 1 workspace center | 1 owner, 3 subscriptions | F9 |
| Periodic polls touching input | 1 (120 Hz Regions) | 0 | F6 |
| Hover regression guards | 5 (REG-022/024/025/026/027/029/133) | 1 property test + 1 live cycle test | class removal |
| Release test-only lines | ~190 (`window.rs`) + 1,393 (`live_e2e`) | 0 in product; testkit crate | F8 |
| Contained-panic visibility | stderr only | `Glance.log` + counter | F7 |
| Full-screen observability | none | one line per revision | F10 |

These are estimates; the line counts are MEASURED, the reductions are reasoned from the code that would be deleted. The MB effect is ~0; the wins are wakeups, latency, and bug classes.

### 7.6 Incremental migration (shippable at every step)

1. **Instrument first (1 day).** Add `diag::log("display", …)` on every display/fullscreen/active change and `diag::log("panic", …)` in the guard. No behavior change. Ship.
2. **Extract `DisplayWorld` (2–3 days).** Move the three observers behind one module, keep emitting the existing `PlatformEvent`s, buffer until the sink exists. Tests: recorded fixtures + startup race. Ship; the machine is untouched.
3. **Extract `PresenceState` (2–3 days).** Reimplement `PassiveEdgeTracker` as the pure reducer; keep `GlobalEdgeMonitor` and the `Armed` protocol as a compatibility shim that calls the reducer. Add shadow logging: every signal from the old path and the new path is compared; a dev build logs mismatches. Run the 100-cycle live suite. Ship behind `GLANCE_INPUT_HUB=1`.
4. **Remove the arm/disarm protocol (3–4 days).** Make the monitor permanent; delete `SetPassiveEdgeMonitor`, `SetPassiveEdgeFocus`, `Armed`, the synthetic timer and the fence; switch the UI to publish shapes. Gate: hover parity 100/100, collapse re-entry latency, click-through matrix. Ship as the default; keep the old path for one release behind the env flag.
5. **Replace the Rune Regions poll (native v1.4 or a two-window input surface).** With shapes published, the input window is exact; delete `OverlayInput::Regions` and the Rune monitor pair. Gate: expanded stationary wake count and click-through.
6. **Focus guard + testkit (2 days).** Activation ledger, `UserGesture`, move `window.rs` test APIs and `live_e2e` behind a feature. Gate: 3-app close matrix, `nm` check, release binary size.
7. **Delete the old code and guards.** Remove `hover.rs` shim, `REG-024/025/026/027/029/133` guards that no longer describe a possible state; update ADR 0003 and add ADR 0004 "one presence source".

Risk controls: every step keeps the existing `PlatformEvent` names until step 4, so the machine and Settings can be tested unchanged; shadow mode catches divergence before deletion; the live suite is the only gate that needs the Mac, and it already exists (`wake_live.rs`, `settings_hover_protocol_live.rs`).

## 8. Cross-area observations

- `crates/glance-app/src/live_e2e.rs` is 1,393 lines and is compiled into the product (`mod live_e2e`, `main.rs:13`); the test-only input APIs it uses live in `window.rs` (F8). The app-composition auditor should decide whether this moves to a testkit.
- `crates/glance-macos/src/settings_window.rs` is 5,834 lines and owns its own key/resign semantics; the Settings auditor should reconcile F3/F5 with the activation design.
- `crates/glance-core/src/machine.rs` is 2,609 lines with 219 hover mentions; the core auditor should own the extraction of `PresenceState`/`HoldReason` (§7.1) rather than patching hover in place.
- The 120 Hz poll is in the Rune dependency (`rune@81a4765:crates/rune/src/platform/macos/pointer.rs`), not this repo; the Rune/UI auditor should own the two-window input change (F6).
- `crates/glance-macos/src/quicklook.rs:472-477, 568-579` is the model for F3: capture previous frontmost, observe resign-active, check frontmost at close. Reuse it.
- `crates/glance-macos/src/tray.rs:65-77` uses a bare `catch_unwind`; `crates/glance-macos/src/tray.rs:168` uses `guarded`. The same file demonstrates the inconsistency (F7).
- `crates/glance-app/src/main.rs:3207-3212` calls `precreate_shell_on_hover()` on every edge event; `crates/glance-macos/src/settings_window.rs:4157-4162` re-parses argv/env each time. The Settings auditor should own that hook.
- `scripts/vsession` REG-173 (AppKit coalesces `mouseMoved`; final position lost) is a warning for any event-sampled pointer design: prefer the event's `location` or a final sample on `LeftMouseUp`.
- `docs/adr/0003-focus-safety.md` is stale (F3) and cross-references #45/#48/#60; the lead should amend it before the v1.4 cutover.
- `crates/glance-core/src/wake.rs` is only a trace ring, despite the brief's "sleep/wake" label; there is **no** `NSWorkspaceWillSleep`/`DidWake` observer in the product. After system sleep, the panel's Space association and the display snapshot rely on later notifications (SPECULATIVE risk). The display/wake owner should confirm.

## 9. Open questions for the user / lead

1. **Settings activation:** ADR 0003 promises "opening Settings makes Glance active and closing restores the previous app"; the shipped default is a non-activating panel that keeps the user's app frontmost. Which is the product contract? If the non-activating panel is final, the restore session should not exist at all (F3); if mode A is final, the ADR and the gate must say so and the panel path should be removed.
2. **Full-screen definition:** should the pill hide when *any* window covers the display, only when the frontmost app is full screen, or only for native full-screen Spaces? The current answer is "any covering window", which fires on a menu-bar-hidden maximized app (F4). The user's answer changes the detector.
3. **Stage Manager:** is Stage Manager supported? If yes, the detector needs a live matrix and probably a different signal (F4). If no, say so and skip the fallback when Stage Manager is on.
4. **Pill hover geometry:** is it intentional that hover starts ~14 pt below the visible 38 pt pill (the 52 pt canvas) and 2–4 pt outside the silhouette? If not, the input shape should come from the render tree, not the canvas constant.
5. **Click-through precision:** is a small transparent input window (exact shape, no poll) acceptable, or must the 680×220 canvas itself be click-through per pixel? The answer decides whether the native v1.4 shell needs one window or two (F6).
6. **Real-input certification:** can the release gate be allowed to use `CGEvent` warps/clicks on the user's Mac (like `wake_live`) for the notch click-through test? Without it, F8 cannot be closed.
7. **Logging budget:** is one `display:` line per state change (a few per hour) acceptable in `Glance.log`? It is the only way to diagnose F4/F9 in the field.

## 10. Coverage table

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-macos/src/window.rs` | 586 | yes |
| `crates/glance-macos/src/hover.rs` | 614 | yes |
| `crates/glance-macos/src/fullscreen.rs` | 788 | yes |
| `crates/glance-macos/src/display.rs` | 224 | yes |
| `crates/glance-macos/src/focus.rs` | 224 | yes |
| `crates/glance-macos/src/objc_guard.rs` | 79 | yes |
| `crates/glance-macos/src/lib.rs` | 26 | yes |
| `crates/glance-macos/src/tray.rs` | 484 | yes (guard inventory and cross-calls) |
| `crates/glance-macos/src/media_time.rs` | 1,740 | partial: 285-365 (define classes), cross-calls only |
| `crates/glance-macos/src/airdrop.rs` | 843 | partial: 205-374 (delegate/guards) |
| `crates/glance-macos/src/drop.rs` | 833 | partial: 294-440 (define class/guards) |
| `crates/glance-macos/src/quicklook.rs` | 641 | partial: 455-580 (focus/resume precedent) |
| `crates/glance-macos/src/settings_window.rs` | 5,834 | partial: 295-365 (activation mode), 3455-3574 (show/activation), 4140-4360 (hover shell, QA activation), 4260-4285 and 5065-5080 (unguarded main helpers), 620-680 (key/resign guards) |
| `crates/glance-macos/src/settings_window/views.rs` | 13,000+ (module) | partial: guard inventory via grep; not owned |
| `crates/glance-core/src/display.rs` | 512 | yes |
| `crates/glance-core/src/focus.rs` | 242 | yes |
| `crates/glance-core/src/hotkey.rs` | 266 | yes |
| `crates/glance-core/src/wake.rs` | 269 | yes |
| `crates/glance-core/src/machine.rs` | 2,609 | partial: 40-100 (config), 440-620 (predicates/effects), 634-1235 (hover/pointer/drop), 1280-1450 (toggle/escape), 1460-1620 (paste/drop), 1870-2065 (settings/config), 2180-2530 (expand/collapse/timers) |
| `crates/glance-core/src/platform.rs` | 733 | partial: 280-400 (commands), 650-733 (FakePlatform) |
| `crates/glance-app/src/main.rs` | 7,279 | partial: 140-180 (TLS/env), 1090-1134 (initial target), 1360-1410 (settings close/focus handlers), 1496-2067 (command sink), 2110-2230 (lazy adapters/quit), 2250-2420 (overlay spec/monitors), 3120-3382 (monitor install/wiring), 7024-7173 (focus A/B) |
| `crates/glance-app/src/live_e2e.rs` | 1,393 | partial: 1000-1060 (synthetic fullscreen/displays), 780-900 (mouse/key injection) |
| `crates/glance-ui/src/notch_shell.rs` | 2,000+ | partial: 1110-1235 (command deferral/keys), 1600-1686 (silhouette hit/hover) |
| `crates/glance-ui/src/hotkey.rs` | 67 | yes |
| `crates/glance-macos/tests/hover_tracker.rs` | 271 | yes |
| `crates/glance-macos/tests/fullscreen_parser.rs` | 221 | yes |
| `crates/glance-macos/tests/notch_logic.rs` | 210 | yes |
| `crates/glance-macos/tests/settings_hover_protocol_live.rs` | 209 | yes |
| `crates/glance-macos/tests/hover_live.rs` | 95 | yes (extra, evidence) |
| `crates/glance-macos/tests/fullscreen_live.rs` | 103 | yes (extra, evidence) |
| `crates/glance-macos/tests/display_live.rs` | 78 | yes (extra, evidence) |
| `crates/glance-e2e/tests/notch_mouse_events.rs` | 44 | yes |
| `crates/glance-e2e/tests/live_window.rs` | 73 | yes |
| `crates/glance-app/tests/hotkey_live.rs` | 293 | yes |
| `crates/glance-app/tests/wake_live.rs` | 337 | yes |
| `docs/adr/0003-focus-safety.md` | 90 | yes |
| `docs/regressions.md` (this area) | 157 entries | partial: all hover/display/focus/input entries (REG-021..030, 047, 060-062, 116, 133, 140, 143-145, 153, 173, 178) |
| `crates/glance-core/tests/hover_rearm.rs` | 380+ | partial: 1-120, cross-referenced |
| `crates/glance-core/tests/multimonitor_fullscreen_bridge.rs` | 904 | partial: 1-130, 400-560, cross-referenced |
| `rune@81a4765:crates/rune/src/platform/macos/pointer.rs` | 320 | yes (dependency behavior) |
| `rune@81a4765:crates/rune/src/platform/macos.rs` | 444 | partial: 57-100 (panel class), 220-330 (adopt/configure) |
| `rune@81a4765:crates/rune/src/overlay/any_host.rs` | 500 | partial: 40-70 (deadline chain), 460-510 (pointer observe) |
| `rune@81a4765:crates/rune/src/overlay/keys.rs` | 100 | yes |
| `rune@81a4765:crates/rune/src/platform/macos/presentation.rs` | 131 | partial: 1-100 (presence/carry out) |

**Not read / unavailable:** the vendored winit view (outside this repo, read only the tracking-rect and `acceptsFirstMouse` sites), and `crates/glance-macos/src/settings_window/` submodules beyond the guard inventory (owned by the Settings auditor).
