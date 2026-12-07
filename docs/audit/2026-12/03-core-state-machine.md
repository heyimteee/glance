# 03 — Core state machine, platform seam, configuration & settings model audit

Auditor scope: `crates/glance-core/src/{machine.rs, platform.rs, presentation.rs, motion.rs, wake.rs, focus.rs, hotkey.rs, display.rs, config.rs, settings.rs, background.rs, diag.rs, contrast.rs, lib.rs}`, `crates/glance-core/Cargo.toml`, the tests that exercise them, ADR 0003 and ADR 0004. Commit: `02629e6` (v1.3.3, 2026-12-05).

All line numbers are from the checkout at `02629e6`. Nothing in the repo was modified.

---

## 0. Executive summary

`glance-core` contains a good idea (effects as data, a platform seam, pure sub-machines for media/calendar/shelf/display) wrapped around a central object that is **a 38-field coordinator with ten booleans, six `Option<Attempt>` timer latches and six `Seq` counters**, mutated in place across 143 methods (most of them take `&mut self`). It is not a state machine in the sense the brief (and Glance's own dependency) defines. The four-phase `NotchPhase` enum describes interaction, not resources; the real resource tier is hidden in `gpu_released` + `prewarmed_surface`. The hover/reveal state that produced REG-024, REG-025, REG-027, REG-028, REG-029, REG-047 and REG-133 is one `hovered: bool` serving seven different meanings and a `dismissed` latch with no lifetime, patched by an after-the-fact effect rewriter (`enforce_hover_wake`). The Settings model is a second, hand-maintained copy of `AppConfig`; a new setting must be wired in 6 files and ~15–20 places, and nothing in the compiler notices if one is missed — `selected_calendar_ids` is already a dead persisted field. The platform "seam" has one real implementation (`FakePlatform`); production bypasses the trait entirely and matches 40 command variants in two ad-hoc runners. The result is a codebase where the same bug class (a latch or timer that outlives the state that justified it) is fixed one path at a time, and a 48-test regression-guard file dominated by source-text greps (81 `read("…")` file loads, 203 `.contains(` assertions) stands in for structural invariants.

**Top 10 findings**

1. **03-F1 (P1)** — `hovered: bool` conflates seven reveal causes and `dismissed` is an unbounded latch; the hover-dead/stuck-open bug class is structural, not incidental.
2. **03-F2 (P0)** — Closing Settings during "Preview" cancels the only collapse timer and leaves the notch expanded with no hold and no deadline. Reproducible; the test suite encodes the half-fix.
3. **03-F3 (P2)** — `SettingsOpened` forces `phase = WarmDormant` even while the display is suspended; `SettingsClosed` then arms `DeepDormant` in a suspended state, falsifying the "suspended ⇒ deep, zero timers" invariant the random walk asserts.
4. **03-F4 (P2)** — `NotchPhase` is used as a memory tier but a fourth/fifth surface state (`gpu_released`, `prewarmed_surface`) is not in it; Settings' budget ledger and phase label can be wrong.
5. **03-F5 (P1)** — Transitions are `fn on_x(&mut self) -> Effects`, not `fn step(state, event, now) -> (state, effects)`; `rune_core::machine` documents the latter verbatim, and Glance imports only its plumbing types.
6. **03-F6 (P1)** — The machine does not own its clock or deadlines; six `(Seq, Option<Attempt>)` pairs and a nine-slot timer table in `glance-ui` implement what one `Deadlines` map and `tick(now)` should.
7. **03-F7 (P1)** — `AppConfig` exists in at least six forms (machine, duplicated `NotchConfig`, Settings model, TOML, native controls, tray); applying a change is a nine-branch hand diff in `on_config_updated`.
8. **03-F8 (P1)** — A new setting costs ~15–20 code references in 6 files, 8–10 hand sync points, 16 identifiers, 10 focus-chain pushes and 11 native callbacks; there is no registry.
9. **03-F9 (P2)** — No validation, schema version or repair reporting on config load; ranges exist only in the Settings model; `selected_calendar_ids` is defined, persisted, tested and never read.
10. **03-F10 (P2)** — Effect order (`Resize → Show`, prewarm-after-resize, share-after-show) is convention asserted by tests, not a type; 40 commands are carried out by three different runners.

**Single highest-leverage change:** replace the coordinator's implicit state with two explicit axes — `Phase` (interaction) × `Surface` (resource) plus a `RevealHolds` set and absolute `Deadlines` in the state — and add a declarative settings registry that generates `AppConfig`, the Settings model, validation, the native controls and the apply path. Together these delete the timer table, the `Seq` fencing, the reveal latches, the config diff and most of the per-setting UI wiring (estimated 2,300–3,000 lines), and they make the recurring bug classes unrepresentable rather than individually guarded.

---

## 1. Map of the area

### 1.1 Files and responsibilities

| File | Lines | Responsibility | Notes |
|---|---:|---|---|
| `machine.rs` | 2,609 | `NotchMachine` coordinator: phase, hover, timers, displays, drop/share/shelf/media/calendar/battery wiring, `NotchSession<P: PlatformBridge>` | 38 fields, 143 fns, 70 `effects.push` |
| `platform.rs` | 733 | `PlatformEvent` (69 variants), `PlatformCommand` (40), `TimerKind` (9), `PlatformBridge` (2 methods), `FakePlatform` | production never implements the trait |
| `settings.rs` | 1,421 | pure Settings model + session (telemetry scheduling), presentation formatting | 23 `pub fn set_*`; 9 config setters duplicated model/session |
| `config.rs` | 314 | `AppConfig` (12 fields), TOML load/save (atomic rename) | no validation, no version, no migration |
| `presentation.rs` | 294 | `ShellPresentation` (4 modes + 3 flags) for enter/collapse frames | takes `now: f64` |
| `motion.rs` | 323 | one `MotionSpec`, `MotionSpeed` newtype, Reduce Motion | good deep module; one source of truth |
| `wake.rs` | 269 | bounded 6-stage wake trace ring | takes `now: f64`; logs via stderr at the UI |
| `display.rs` | 512 | geometry, notch dimensions, display selection, full-screen policy | pure, well factored |
| `focus.rs` | 242 | Settings focus session + focus evidence + focus-ring math | 3-phase session encoded as `Option` + `bool` |
| `hotkey.rs` | 266 | `ShelfPasteShortcut` lifecycle over a backend trait, sticky conflict | deep module; machine keeps a parallel belief |
| `background.rs` | 157 | gate/background key policy + hover-stage evidence | test-mode policy in product |
| `diag.rs` | 78 | one append-only app log (512 KiB truncate) | 5 call sites in `machine.rs`, all calendar/media |
| `contrast.rs` | 728 | WCAG math + Settings palette/pairings audit | two parallel color implementations; one unannotated test |
| `lib.rs` | 30 | module list | — |

### 1.2 Who calls whom

Production (macOS) path:

```
AppKit event / monitor / tray / Settings callback
        │  PlatformEvent
        ▼
glance_ui::NotchShellState  (Rune view state, owns NotchMachine)
  dispatch(event, tx)
    ├─ machine.handle(event) ──► dispatch_event() (69-event match)
    │      └─ on_*() mutate 38 fields, call media/calendar/battery/shelf/share/drop,
    │         return Effects<PlatformCommand> (ordered)
    ├─ sync_shell_presentation() (compares phase/dims)
    └─ apply_effects()
         ├─ ScheduleTimer/CancelTimer ──► own 9-slot timer table, tx.wake_at(due)
         ├─ ReleaseOverlayKeys/Park/Trim/Prewarm/ReleaseGpu ──► UI work + sink
         └─ command_sink ──► glance-app::wire_overlay_command_sink raw_sink
                                └─ 35-command match: AppKit/Rune/macOS services
                                   wrapped by BackgroundMode::forwards_command
```

Test path: `NotchSession<FakePlatform>` → `machine.handle` → `FakePlatform::execute` records commands and timers. `NotchSession` and `PlatformBridge` are used **only** by tests (`grep -rn "NotchSession" crates/glance-app/src crates/glance-ui/src crates/glance-macos/src` returns nothing; `grep -rn "impl PlatformBridge"` returns `platform.rs:627` and one test).

Threads: everything above runs on the main thread. `SettingsSession` telemetry sampling is handed to a serial worker in `glance-macos`; the machine itself is single-threaded. `diag::log` may be called from worker threads.

### 1.3 Interaction state (as implemented)

```
                    explicit Toggle / Preview / Drag / Drop / Paste
                    ┌──────────────────────────────────────────────┐
                    │                                              ▼
  start ──► WarmDormant ──hover_delay──► ExpandedNotch ──leave_delay──► WarmDormant
               │  ▲                          │   ▲                        │
   deep timer  │  │ collapse                 │   │ pointer enter          │ live activity
               ▼  │                          │   │ (cancels leave)        ▼
           DeepDormant ◄── ForceDeepDormant ─┘   └──────────────────► CompactPill
               │  ▲                                                    │  ▲
               │  └────── display reconnect / live activity ──────────┘  │
               └─────── display disconnect / settings open (bug) ────────┘
```

The diagram is deliberately small: **the phases are not where the bugs are**. The bugs live in the axes below. For completeness, the transition table as implemented:

| From | Trigger | To | Notable effects / notes |
|---|---|---|---|
| `WarmDormant` | `PointerEnteredNotch` | `WarmDormant` → `ExpandedNotch` | cancel deep/gpu-release; prewarm if released; arm `HoverEnter` (expand immediately if delay 0) |
| `WarmDormant` | `HoverEnter` (hovered) | `ExpandedNotch` | `expand()`; cancel all timers; show/regions |
| `WarmDormant` | `PointerLeftNotch` | `WarmDormant` | cancel hover; arm `DeepDormant` or enter deep if timeout 0 |
| `WarmDormant` | `DeepDormant` timer | `DeepDormant` | park, trim, release keys, monitor on |
| `WarmDormant` | `GpuRelease` timer | `WarmDormant` | release device only; surface tier changes, phase does not |
| `WarmDormant` | `NotchClicked` / `ToggleNotch` / `PreviewNotch` / drag/drop/paste | `ExpandedNotch` | explicit reveal; preview arms `PreviewToggle`; drag/drop switches to Shelf |
| `WarmDormant` | media/battery activity | `CompactPill` | `reconcile_live_activity`; suppressed if fullscreen auto-hidden or suspended |
| `WarmDormant` | `DisplaysChanged` (suspended) | `DeepDormant` | `enter_suspended`; monitor off, input none |
| `WarmDormant` | `SettingsOpened` | `WarmDormant` | release surface, cancel timers; **bug F3 if suspended** |
| `DeepDormant` | `PointerEnteredNotch` | `DeepDormant` | prewarm (Resize then Prewarm); arm `HoverEnter` |
| `DeepDormant` | `HoverEnter` / toggle / preview / drag/drop/paste | `ExpandedNotch` | expand; surface already primed |
| `DeepDormant` | media/battery activity | `CompactPill` | wakes from deep |
| `DeepDormant` | `ForceDeepDormant` | `DeepDormant` | trim again (idempotent) |
| `DeepDormant` | `SettingsOpened` | `WarmDormant` | sets warm phase and releases device; **F3/F4** |
| `CompactPill` | `PointerEnteredNotch` | `CompactPill` | Regions; arm `HoverEnter`; hovered |
| `CompactPill` | `HoverEnter` | `ExpandedNotch` | expand |
| `CompactPill` | `PointerLeftNotch` | `CompactPill` | input none; cancel hover; unregister paste chord |
| `CompactPill` | `ToggleNotch` | `ExpandedNotch` | explicit open |
| `CompactPill` | activity ends / fullscreen hides / settings open | `WarmDormant` | `reconcile_live_activity`; settings may keep a live pill |
| `CompactPill` | `ForceDeepDormant` / suspend | `DeepDormant` | park/trim |
| `ExpandedNotch` | `PointerLeftNotch` | `ExpandedNotch` | arm `HoverLeave` (or collapse if delay 0 / fenced) |
| `ExpandedNotch` | `HoverLeave` timer | `WarmDormant` or `CompactPill` | `collapse_from_expanded`; share transient cleared |
| `ExpandedNotch` | `EscapePressed` / `ToggleNotch` / `PreviewToggle` | `WarmDormant` or `CompactPill` | explicit dismissal; sets `dismissed = pointer_inside`; cancels share |
| `ExpandedNotch` | `SetCloseFence(true/false)` | `ExpandedNotch` | cancel/arm leave timer |
| `ExpandedNotch` | drag active / `DragLeft` | `ExpandedNotch` | drag blocks collapse; drag end schedules it |
| `ExpandedNotch` | `SettingsOpened` | `WarmDormant` (or stays `CompactPill`) | hides/release; **Preview can re-expand** (F2) |
| `ExpandedNotch` | share complete/cancel/fail | `ExpandedNotch` | if no other fence, schedule collapse |
| `ExpandedNotch` | `ForceDeepDormant` / suspend | `DeepDormant` | park/trim |

The table already exposes two errors by inspection: `SettingsOpened` is not a total function of the display state (F3), and `Preview` is a second reveal path that `SettingsClosed` does not know about (F2).

### 1.4 Resource state (hidden in two booleans)

```
  Surface::Warm/Visible ──GpuRelease timer (3 s)──► Surface::Released
        ▲                                                │
        │ PrewarmOverlay (hover during delay)             │
        └────────────── Surface::Primed ◄────────────────┘
                            │ ShowOverlay
                            ▼
                        Visible ──collapse──► Warm (closed)
                            │
                            └──ParkGpuSurface / ReleaseGpuSurface──► Absent / Released
```

`NotchPhase` documents four tiers, but `gpu_released` and `prewarmed_surface` encode three more surface conditions that the phase does not name. `NotchPhase::WarmDormant`'s doc comment says "retained surface"; after the 3-second release (`machine.rs:96`, `2118-2138`) that is false.

### 1.5 Events, commands and timers (the interface inventory)

`PlatformEvent` — 69 variants, grouped by producer:

| Group | Count | Examples |
|---|---:|---|
| Pointer / hover | 3 | `PointerEnteredNotch`, `PointerLeftNotch`, `PointerWakeArmed` |
| Drag / drop / payload | 5 | `DragEnteredNotch`, `DropSessionChanged`, `DropFilesDropped`, `DropPayloadRejected` |
| Shelf & paste | 22 | `ShelfItemsLoaded`, `ShelfFilesPasted`, `ShelfPasteHotkeyPressed`, `ShelfQuickLookClosed`, `ShelfItemPrepared`, `ShelfThumbnailReady`, selections, share-from-item |
| Media | 8 | `MediaPlaybackUpdated/Observed/Cleared`, `MediaSourceCleared`, `MediaTransport`, `MediaHelperStatusChanged` |
| Battery / power | 3 | `BatteryUpdated`, `BatteryAlertChanged`, `LowPowerModeChanged` |
| Calendar & reminders | 10 | `CalendarAuthChanged`, `CalendarUpdated`, `SelectCalendarDay/Week`, `ToggleReminder` |
| Display | 3 | `DisplaysChanged`, `ActiveDisplayChanged`, `FullscreenStateChanged` |
| Settings | 2 | `SettingsOpened`, `SettingsClosed` |
| Share | 3 | `ShareCompleted/Cancelled/Failed` |
| Overlay / notch actions | 5 | `NotchClicked`, `ToggleNotch`, `PreviewNotch`, `EscapePressed`, `SelectTab` |
| Tray & config | 2 | `TrayAction`, `ConfigUpdated` |
| timers & explicit park | 3 | `TimerFired`, `SetCloseFence`, `ForceDeepDormant` |

`PlatformCommand` — 40 variants: overlay/panel 6 (`Resize`, `SetOverlayInput`, `Prewarm`, `Show`, `Request/ReleaseOverlayKeys`), surface lifecycle 3 (`EnterWarmDormant`, `ParkGpuSurface`, `ReleaseGpuSurface`), timer 2, passive input 2 (`SetPassiveEdgeMonitor/Focus`), shelf/paste 7, calendar 6, media 3, share 2, display 1, settings 1, config 1, quit 1, trim 1, capture/tray 2, `HoverTrace` 1.

`TimerKind` — 9, with the deadline source:

| Kind | Delay | Source | One-shot? |
|---|---|---|---|
| `HoverEnter` | 100 ms default (0–600 Settings, TOML unchecked) | `NotchConfig.hover_delay` | yes |
| `SyntheticHoverEnter` | 120 ms | `SYNTHETIC_HOVER_DEBOUNCE` const | yes |
| `HoverLeave` | 300 ms default (0–∞ TOML, no UI) | `NotchConfig.leave_delay` | yes |
| `DeepDormant` | 60 s default (UI 15–300; 0 = immediate) | `NotchConfig.deep_dormant_timeout` | yes |
| `GpuRelease` | 3 s | `GPU_RELEASE_DELAY` const | yes |
| `CalendarMidnightRollover` | until next local midnight | `calendar.rs:181` | yes, re-armed |
| `MediaPauseIdleGrace` | 5 s | `media.rs:28` | yes |
| `BatteryAlertDismiss` | 3 s | `battery.rs:18` | yes |
| `PreviewToggle` | 0.2–3.0 s clamped | `on_preview(duration_ms)` | yes |

Only the first five are scheduled by `NotchMachine`; the other four are scheduled by the sub-machines but share the same `TimerKind` list and the same UI table. This is the concrete argument for one `Deadlines` map: 9 kinds, 9 slots, 4 places that must list them.

### 1.6 Settings data flow

```
defaults ─┐
config.toml ──► ConfigStore::load_or_default ──► AppConfig ──► NotchShellState::from_app_config
                                                            ├─ machine.app_config (copy 1)
                                                            ├─ machine.config (copy 2: hover/leave/deep only)
                                                            ├─ SettingsModel.config (copy 3, on open)
                                                            └─ native controls (copy 4)
Settings edit ──► SettingsModel::set_x (clamps) ──► SettingsAction::ConfigChanged(AppConfig)
              ──► overlay.update(ConfigUpdated) ──► machine.on_config_updated (nine-branch diff)
              ──► effects: OS command per changed field + SaveConfig(AppConfig)
              ──► ConfigStore::save (fsync + rename)
              ──► sync_open_settings_from_overlay → SettingsModel (copy 3 refreshed)
```

Tray toggles mutate `machine.app_config` directly (`machine.rs:1957-1963`); the notch Calendar CTA does the same (`674-699`). Three writers, one persistence effect.

---

## 2. Findings

### 03-F1 — `hovered` conflates seven reveal causes; `dismissed` is an unbounded latch

**Severity: P1** (recurring, user-visible "hover does not open" class)

**Evidence**
- **MEASURED** `machine.rs`: `self.hovered = true` at 7 distinct sites: synthetic wake-armed entry (1038), real pointer entry (1135), Shelf drop staging (1311), rejected payload (1354), text paste (1541), file paste (1568), image paste (1605). `self.hovered = …` is assigned 21 times.
- **MEASURED** `self.dismissed = …` is assigned 11 times; only 3 of those read a real observation (`self.pointer_inside`, lines 1400, 1436, 2162). The rest are hard clears.
- **READ** The comment at `machine.rs:139-141` admits the conflation: "Actual pointer presence in the notch/wake band, unlike `hovered`, which a pasted result also raises to keep the notch open."
- **READ** `dismissed`'s doc (`machine.rs:146-148`): "cleared only by a real pointer leave or by re-arming the monitor with the cursor outside the band." Those are events the machine may never receive (Settings covers the notch; the cursor stays parked).
- **History** REG-024 (`docs/regressions.md:44`): "a focus re-arm with the cursor outside left the dismissal/park fence set". REG-025 (`:45`): "Toggle/Escape/ForceDeepDormant set `dismissed` unconditionally … fenced the next hover". REG-133 (`:128`): unreliable hover. Commit `42d92a0` rewrote the fence to `self.pointer_inside` and added `enforce_hover_wake`, but did not remove the latch.

**Bug class it produces:** a truth that must be released by an external observation, where the observation is optional. Any path that sets the latch while the pointer is somewhere the notch cannot see (over Settings, over another display, after a menu-bar action) fences hover until an unrelated later event. Symmetrically, `hovered` stays true for a paste result, so "is the pointer really there?" is only answerable through the separate `pointer_inside` bool; only `sync_shelf_paste_shortcut` (2238-2244) and `enter_compact_pill` (2287-2291) remember to use it.

**Root design cause:** no model of *why* the notch is open. A single bool is used as a set, and the dismissal fence is a bool with no owner or lifetime.

**Blast radius:** every hover/expand/collapse path; keyboard capture (`Cmd+V` registration is derived from `phase && pointer_inside`, `machine.rs:2238-2244`); drag/drop wake; Settings preview; tray toggle; all of `hover_rearm.rs`, `settings_hover.rs`, and the two random walks. Production symptom is total loss of hover until a pointer leaves and re-enters.

**Target design**

```rust
bitflags! {
    pub struct RevealHolds: u8 {
        const POINTER   = 1 << 0; // real pointer inside, owned by PointerEntered/Left
        const EXPLICIT  = 1 << 1; // tray/keyboard toggle
        const PREVIEW   = 1 << 2; // Settings Preview, owned by its deadline
        const DRAG      = 1 << 3; // drop session active
        const PASTE     = 1 << 4; // async paste result revealed the notch
    }
}
pub enum Dismissal { None, UntilPointerLeaves, Until(Instant) }
```

`dismissed` becomes a value that is *derived* into `input` and can only be set together with `pointer_inside == true`; on every pointer observation, `Dismissal::UntilPointerLeaves` is dropped when `pointer_inside == false`. `hovered()` stays as a compatibility accessor (`holds.intersects(POINTER | PASTE | …)`) so the UI does not have to change at once. A single `fn holds(&self) -> RevealHolds` replaces seven assignments and the `sync_shelf_paste_shortcut` special case becomes `self.holds.contains(POINTER) && phase.is_expanded()`.

**Estimated effect:** −40 to −60 lines in `machine.rs`; 21 + 11 mutation sites become ~6; the `dismissed` fence class disappears. Migration risk: medium — accessor shims keep the UI compiling; the behavioural risk is concentrating in the "should this reveal reason collapse?" decision, which must be enumerated per reason.

**How to verify:** (a) `debug_assert!(!state.dismissed.is_active() || state.input == Input::Inside)` in `handle`, so the illegal combination cannot survive a dev build; (b) property test: for any event sequence, if `pointer_inside == false` then a subsequent `PointerEntered` always arms a reveal (the REG-024/025 property); (c) keep the 100-cycle test.

---

### 03-F2 — Closing Settings during Preview leaves the notch expanded with no timer (orphaned reveal)

**Severity: P0** (reachable user-visible stuck notch)

**Evidence**
- **READ** `on_preview` (`machine.rs:1411-1428`) expands and arms `TimerKind::PreviewToggle`; it does not set any hold and does not check `settings_open`.
- **READ** `on_settings_closed` (`machine.rs:1917-1946`) calls `cancel_preview()` (1925) and then only re-arms the monitor/focus/deep-dormant deadline. It never collapses or re-reconciles the phase.
- **READ** The regression test itself encodes the hole: `notch_machine.rs:1299-1310` opens Settings, dispatches `PreviewNotch`, asserts `ExpandedNotch`, dispatches `SettingsClosed`, and asserts **only** that the timer is gone. It does not assert the phase; the phase remains `ExpandedNotch`.
- **INFERRED** Trigger: Settings → Preview (button), then close Settings (traffic light, Cmd+W, or Esc) before the 0.2–3.0 s clamp expires (`1421`). `cancel_preview` removes the only deadline; `hovered` is false (Settings had the pointer); `pending_hover_leave` is none; `dismissed` is false. Nothing will ever schedule a collapse until the user happens to move into and out of the notch.
- **READ** The sibling test `settings_hover.rs:57-78` ("preview-then-close") avoids the case by toggling twice before closing, which makes the state consistent again; it does not cover the real path.

**Bug class:** a one-shot deadline is also the only record that the reveal was temporary. Cancelling the deadline without releasing the reason leaves the state alive forever. This is the same shape as REG-150 (Preview originally used a sleeping thread that could not be cancelled) — the timer is now cancellable, but the *reason* is not modeled, so cancellation and collapse were conflated.

**Root design cause:** same as F1: `Preview` is not a hold. `on_settings_closed` has an implicit invariant "phase is already dormant or an active pill", which is false after Preview.

**Blast radius:** Settings Preview, Settings close, Esc-to-close, any future "temporary reveal" (a toast, an onboarding demo). The notch stays at `OverlayInput::Regions`, so it can swallow clicks over the app.

**Target design:** `RevealHolds::PREVIEW` is added in `on_preview` and removed by the preview deadline, by a user toggle/hover, and by `SettingsClosed`. After every hold removal, one shared `fn settle_phase(&mut self, now)` decides: if holds empty and `phase == Expanded`, schedule leave or collapse. This is exactly the same function `PointerLeft` calls today (via `maybe_schedule_collapse`), so the fix is to call it from `on_settings_closed` after dropping the preview hold, not to add another special case.

**Estimated effect:** +8 lines in the target model; −1 bug class. Migration risk: low. **Verify:** new test `settings_close_during_preview_collapses` asserting `WarmDormant` (or `CompactPill` if live activity) and no visible overlay; a second variant with a live pill.

---

### 03-F3 — Settings open/close corrupts the display-suspended state

**Severity: P2**

**Evidence**
- **READ** `on_settings_opened` (`machine.rs:1878-1913`) sets `self.phase = NotchPhase::WarmDormant` (1899) whenever the notch is not an active pill. It does not consult `display_suspended`.
- **READ** `on_settings_closed` (`machine.rs:1938-1944`) arms `DeepDormant` when `phase == WarmDormant && !hovered && !drop.is_active() && pending_deep_dormant.is_none()` — again without `!display_suspended`.
- **MEASURED** The invariant tests assert the opposite: `multimonitor_fullscreen_bridge.rs:837-853` requires suspended ⇒ `DeepDormant`, no `HoverEnter`, no `HoverLeave`, no `DeepDormant` timer; `notch_machine.rs:1075-1093` requires `DeepDormant` to have no deep timer. Neither random walk includes `SettingsOpened/Closed` while suspended, so the combination is unexercised.
- **INFERRED** Reachable when `preferred_display_uuid` is disconnected and `auto_switch_display == false` (`display.rs:438-440` → `DisplaySelection::Suspended`), and the user opens Settings from the tray. After close: `display_suspended == true && phase == WarmDormant && pending_deep_dormant.is_some()` — three invariants false at once, and the Settings memory pane reports "Notch: Warm Dormant" / highlights the Warm budget while the surface is parked.

**Bug class:** a global event (`SettingsOpened`) overwrites a phase that is a *function* of another input (`display_suspended`), instead of deriving phase from inputs. The same shape will recur for any new modal (a sheet, a permission dialog).

**Root cause:** `phase` is written imperatively in each handler; there is no `recompute_phase()` and no total ordering between `modal`, `display`, `holds`, `activity`.

**Blast radius:** Settings + display disconnect; budget/phase telemetry; a redundant wake. Low user impact today, but it falsifies the model the tests and the memory cockpit rely on.

**Target design:** `fn desired_phase(&self) -> Phase` derived from `(display, modal, holds, activity)`, called at the end of every transition, with effects emitted by `reconcile(prev, next)`. Alternatively, make `SettingsOpened` store only `modal = Settings` and leave `phase` alone (a modal is not a phase). The latter is smaller and fixes this case: Settings does not need to change the notch phase at all; it needs to release the surface and gate hover, which are surface/effect decisions.

**Verify:** add `SettingsOpened/Closed` to the multimonitor random walk's event mix at `multimonitor_fullscreen_bridge.rs:765-830`, and a deterministic test for the suspended case.

---

### 03-F4 — `NotchPhase` is an interaction enum used as a resource tier; the real tier is hidden in two booleans

**Severity: P2**

**Evidence**
- **READ** `NotchPhase` doc (`machine.rs:22-35`): four tiers, each with a memory claim. `WarmDormant` is "retained surface"; `DeepDormant` is "surface parked".
- **READ** The 3-second GPU release (`machine.rs:96`, `2118-2138`) keeps `phase == WarmDormant` while setting `prewarmed_surface = false, gpu_released = true` and emitting `ReleaseGpuSurface`. That is a fifth tier not in the enum.
- **READ** `prewarm_for_wake_surface` (`2366-2387`) sets `prewarmed_surface = true, gpu_released = false` while the phase is still `DeepDormant` — a sixth tier (surface created, phase deep).
- **MEASURED** `gpu_released` is assigned 10 times, `prewarmed_surface` 10 times; the legal combinations are exactly three (`(false,false)` warm/normal, `(true,false)` released, `(false,true)` prewarmed) but the type permits four including `(true,true)`.
- **READ** Settings uses the phase as a memory tier: `settings.rs:697-702` labels the ledger "Deep ≤ 18 MB / Warm ≤ 22 MB / Compact ≤ 30 MB / Expanded ≤ 46 MB" and activates one by `telemetry.phase` (`memory_presentation`, 737-754). After Settings opens from Deep, `phase` is set to Warm (`machine.rs:1899`) although the caches are trimmed and the device released, so the cockpit highlights the wrong budget.
- **History** #63/#64 (Metal device re-creation, 45–55 MB AGX per live device), commit `61a1d69` "release the Rune GPU device three seconds after collapse" — the release was added as a boolean on top of the enum, which is why the tier no longer matches the name.

**Bug class:** state whose name promises a resource guarantee that the type does not enforce; every consumer that trusts the name (memory ledger, phase chip, tests) can be wrong. Also makes "warm" and "deep" non-exclusive predicates (`is_deep_dormant() && surface_warm()` is legal and tested at `notch_machine.rs:1046-1051`).

**Root cause:** one enum answering two questions (what is the notch doing? what resources exist?).

**Target design**

```rust
pub enum Phase { Dormant, CompactPill(PillKind), Expanded { tab: Tab } }
pub enum Surface { Absent, Released, Primed, Warm, Visible } // one axis, one truth
```

`Phase` keeps the interaction meaning; `Surface` owns the GPU/panel lifetime. `dimensions()` uses `Phase`; the memory ledger and the release policy use `Surface`; `is_warm()`/`is_deep()` become `surface == Warm | Released` and `surface == Absent`. The prewarm case is `phase == Dormant && surface == Primed`, which is legal and legible.

**Estimated effect:** 2 bools + ~20 assignments → 1 enum + one `set_surface` helper; the 10 `gpu_released`/`prewarmed_surface` writes collapse to ~6 transitions. Migration risk: medium (touches every `phase` consumer); keep `gpu_released()`/`has_prewarmed_surface()` as derived accessors during migration.

**Verify:** `debug_assert!(state.check_resource_consistency())` where `Visible ⇒ phase.is_visible()`, `Absent ⇒ !overlay_visible`, `Primed ⇒ phase.is_dormant()`; add the memory-ledger assertion to a test that opens Settings from Deep.

---

### 03-F5 — Transitions are impure `&mut self` methods; the vendored state-machine pattern is ignored

**Severity: P1** (major maintenance cost; blocks property testing)

**Evidence**
- **READ** `handle` (`machine.rs:587-590`) calls `dispatch_event` then `enforce_hover_wake`. `dispatch_event` (`634-835`) is a 69-arm match of `&mut self` handlers. Many handlers call `crate::diag::log` (calendar 675, 691; media 1727-1751), clone `AppConfig` (685, 696, 1962, 2052), and mutate sub-machines. State is not a value; only effects are.
- **MEASURED** `grep -c '^    \(pub \)\?\(const \)\?fn ' machine.rs` = 143 functions; `effects.push` = 70; `self.hovered = ` = 21; `self.pending_* = ` = 23.
- **READ** `rune_core::machine` (the dependency Glance imports `Attempt`, `Effects`, `Seq` from) opens with: *"Explicit state machines: one `enum State` whose variants carry only the data valid in them, and one transition, `fn step(state: &mut State, event: Event) -> Effects<Effect>`, that returns what should happen instead of doing it… a combination of flags that means nothing can't be built."* (`~/.cargo/git/checkouts/rune-…/81a4765/crates/rune-core/src/machine.rs:1-8`). Glance uses three of its four exports and none of its pattern.
- **INFERRED** Because transitions mutate in place, a test cannot call `step` on a snapshot, cannot shrink a failing sequence, and cannot assert that two equivalent event orders produce the same state. The two random walks (`notch_machine.rs:973-1095`, `multimonitor_fullscreen_bridge.rs:741-904`) are the workaround: 2,000 and 400 random dispatches with hand-written post-conditions.

**Bug class:** no local reasoning. Every handler must remember all invariants (surface, holds, timers, keys, share fence) because there is no type or central check. The 143 methods and 70 push sites mean the invariant "expanded ⇒ Surface::Visible" is enforced 6 times by hand and can be missed once.

**Root cause:** an object with methods was chosen where the dependency offers a reducer. Effects as data is good and should be kept; mutation in place is the part to remove.

**Target design**

```rust
pub fn step(mut state: State, event: Event, now: Instant) -> Step {
    let prev = state.clone();
    state.dispatch(event, now);          // still match, but on a value
    state.reconcile(now);                // one place derives phase/surface/effects
    let effects = diff(&prev, &state);   // typed effects, not 70 pushes
    Step { state, effects, next_wake: state.deadlines.next() }
}
```

This is not a rewrite of every handler on day one: `State` can initially wrap the existing fields, `step` can take `&mut` internally, and the public API can still be `handle`. The value is (a) the snapshot/diff seam and (b) one `reconcile` for all derived state. `NotchSession` then disappears; the app calls `step` and executes effects.

**Estimated effect:** enables deleting `NotchSession` (80 lines) and `FakePlatform`'s 20-field mirror (≈270 lines) in favour of a recorded `Vec<Effect>`; `machine.rs` itself shrinks mostly through F1/F4/F6 (estimate −800 to −1,100 lines). Migration risk: high if done as a big bang; low if `State` is introduced as a struct that borrows the same fields and `step` is a thin wrapper first.

**Verify:** add `State::check()` (see §6) and a deterministic replay test: any event sequence, replayed from the saved `State`, produces identical effects.

---

### 03-F6 — The machine does not own its clock or deadlines; six `Seq`/`Option<Attempt>` pairs and a nine-slot table in the UI implement timers

**Severity: P1**

**Evidence**
- **READ** `NotchMachine` has six triples: `hover_enter_seq/pending_hover_enter` (160-161), `synthetic_hover_seq/pending_synthetic_hover` (162-163), `hover_leave_seq/pending_hover_leave` (164-165), `deep_dormant_seq/pending_deep_dormant` (166-167), `gpu_release_seq/pending_gpu_release` (168-169), `preview_seq/pending_preview` (170-171). Arm/cancel/reschedule is ~130 lines (`2399-2440`, `2441-2525`) plus `reschedule_deep_dormant_if_needed` (274-292).
- **READ** The actual due time is not in the machine. `ScheduleTimer { delay }` is relative; `glance_ui::NotchShellState::apply_command` stores `PendingTimer { attempt, due: tx.clock() + delay }` and separately keeps nine `Option<PendingTimer>` fields (`notch_shell.rs:1262-1274`), a second nine-way match (`1435-1477`), and a third list in `poll_timers` (`1336-1360`). `glance-app` handles `ScheduleTimer | CancelTimer => {}` (`main.rs:2014`).
- **READ** `PlatformEvent::TimerFired { kind, attempt }` carries no due time (`platform.rs:140-141`), so a late timer is detected only by the attempt token, not by comparing the deadline. `FakePlatform::fire_timer` fires immediately and ignores the delay, so no test can prove a timer does not fire early.
- **READ** Time is injected everywhere else in the core: `SettingsSession` takes `now: f64` on every scheduling method (`settings.rs:1067-1265`), `ShellPresentation::advance(now)` (`presentation.rs:171`), `WakeSample` timestamps, the media clock. `NotchMachine` is the one component with no `now` parameter, so its deadline policy lives in the host. The two paradigms coexist in one process (F6).
- **MEASURED** `TimerKind` has 9 variants and is hand-mapped in four places: `platform.rs:19-40`, `notch_shell.rs:1262-1274`, `:1336-1360`, `:1464-1476`.
- **History** REG-047 (`docs/regressions.md:58`): "timers leaked on park/suspend/full-screen hide"; REG-024: stale hover timer opened the notch after the pointer left; REG-150: Preview's thread could not be cancelled. Every one is a timer ownership bug.

**Bug class:** a timer exists in two states at once (machine's `Option<Attempt>` and UI's `PendingTimer`); either side can drop, overwrite or fire it. The `Seq` fencing is a compensating mechanism: it detects that the machine no longer holds that attempt, but it cannot answer "what is the next deadline?" or "did this fire on time?".

**Root cause:** the clock is considered a platform concern, but a one-shot deadline is state. Splitting them guarantees a sync point per timer.

**Target design**

```rust
pub struct Deadlines { slots: [Option<Instant>; TimerCount] } // or BTreeMap<TimerKind, Instant>
impl Deadlines {
    fn arm(&mut self, kind: TimerKind, at: Instant) -> Option<Effect>;
    fn cancel(&mut self, kind: TimerKind) -> Option<Effect>;
    fn next(&self) -> Option<(TimerKind, Instant)>;
}
pub enum Event { ..., TimerFired { kind: TimerKind, due: Instant } }

pub fn tick(state: &mut State, now: Instant) -> Step {
    for (kind, due) in state.deadlines.due(now) {
        state.dispatch(Event::TimerFired { kind, due }, now); // due must match the slot
    }
    ...
}
```

`Attempt`/`Seq` disappear from Glance entirely (they are already only used here). The Rune host becomes:

```rust
let step = step(state, event, Instant::now());
for e in step.effects { execute(e); }
if let Some((_, due)) = step.next_wake { tx.wake_at(due); }
```

`NotchShellState` keeps no timer table, no `poll_timers` loop, no `timer_slot`/`timer_slot_mut`. `FakePlatform` becomes a `TestClock` that advances time and delivers the due event.

**Estimated effect:** −250 to −320 lines (machine arms/cancels + UI table/loops); 6 `Seq` + 6 `Option<Attempt>` + 9 UI slots + 3 nine-way matches → 1 `Deadlines` + 1 `next()`; timer behavior becomes deterministic and testable at exact instants. Migration risk: medium; do it in one PR because it touches both crates, but the machine can keep emitting `ScheduleTimer` while the UI keeps its table as a compatibility layer during the transition (the new `Deadlines` then shadows it).

**Verify:** `FakeClock` test: arm 100 ms, advance 99 ms → no event; advance 1 ms → one event; re-arm before fire → first due is stale and ignored. Delete REG-150's timer-specific assertions and replace with deadline assertions.

---

### 03-F7 — `AppConfig` has six live forms; `on_config_updated` is a hand-maintained nine-branch diff

**Severity: P1**

**Evidence**
- **READ** Copies: `machine.app_config` (`machine.rs:135`), `machine.config: NotchConfig` duplicating `hover_delay/leave_delay/deep_dormant_timeout` (`134`, `203-204`), `SettingsModel.config` (`settings.rs:254`), `AppConfig` serialized to TOML (`config.rs:207-313`), and the native controls' values (`pages.rs:970-1010`). The tray keeps `exclude_from_capture`/`show_menu_bar_icon` (`glance-macos/src/tray.rs`), and the app keeps a `live_phase` mirror (`main.rs:1055-1071`).
- **READ** `on_config_updated` (`machine.rs:1978-2056`) computes nine `*_changed` booleans, copies five fields into locals, mutates three `self.config` fields, then applies effects field by field, then **always** pushes `SaveConfig`. `motion_speed` and `selected_calendar_ids` have no branch (motion is read on demand; `selected_calendar_ids` is never read anywhere).
- **MEASURED** A new `AppConfig` field compiles without touching any other file: the struct uses `#[serde(default)]` (`config.rs:73`), `Default` is a separate hand-written impl (`101-118`), and no consumer exhaustively destructures it. `grep -rn selected_calendar_ids` returns only `config.rs` and tests.
- **READ** `SettingsModel` duplicates all nine editable setters as `SettingsSession` wrappers (`settings.rs:1359-1421`) that only call, test `is_some`, and `emit`. 63 lines of mechanical duplication.
- **History** REG-053 (`docs/regressions.md:62`): `calendar_enabled` was not persisted from the notch; REG-053's fix added a second direct write (`machine.rs:674-699`). Commit `5fe16bd`/`36e42fd` fixed "Calendar grant … never leaves a dead button" — another path where the model's copy diverged.

**Bug class:** a field added to the model but not to the diff/apply/UI/persistence path is silently ignored. There is no compile error and no test that enumerates fields, so the failure mode is "the setting does nothing" or "the setting reverts on the next unrelated save".

**Root cause:** no schema. The field list exists five times and each copy is maintained by hand.

**Target design:** one registry is the schema (§7). At minimum, add a test that serializes `AppConfig` to `toml::Value`, collects keys, and asserts set equality with `SETTINGS.keys()`; that converts a silent omission into a red test. The structural version generates the field, default, validation, getter/setter, Settings action and UI descriptor from one row.

**Estimated effect:** the diff becomes `for change in old.diff(&new) { effects.extend(change.apply(&mut self)); }` (≈15 lines replacing ≈70); `SettingsModel` setters and session wrappers delete ≈250 lines; the UI build/update deletes ≈700–1,000 lines. Migration risk: medium for the macro, low for the diff loop.

**Verify:** registry round-trip test for every key; a test that every key appears in the General/Media/Memory panes exactly once; a test that a `ConfigUpdated` with only key K changed emits exactly K's effect.

---

### 03-F8 — A new setting costs ~15–20 references in 6 files and 8–10 hand sync points

**Severity: P1** (major maintenance cost; the same hand-maintained-list shape as the user's Settings symptoms)

**Evidence**
- **MEASURED** `hover_delay_ms` appears 18 times outside tests in 5 files: `config.rs:76,104,124`; `machine.rs:193,1988,2004`; `settings.rs:395,397,400,1373,1374`; `settings_window/pages.rs:241,263,986,988`; `settings_window.rs:809,2710,2712`.
- **MEASURED** `show_menu_bar_icon` appears 14 times in 6 files (`config.rs:82,107`; `machine.rs:1984,1998,2555`; `settings.rs:445,446,449,1401,1402`; `pages.rs:447,1010`; `settings_window.rs:887`; `main.rs:2345`).
- **MEASURED** The native pane has 16 `set_identifier` calls, 10 `focus_chain.push`, 9 `views::rule`, 10 `views::setting_row`, and 11 `*Changed:` callbacks (`settings_window.rs:758-911`). For a switch, the label and caption strings are written **twice in adjacent lines**: `switch_control(… "Auto-Switch Display", "Follow the active display on disconnect" …)` and `setting_row(mtm, "Auto-Switch Display", "Follow the active display on disconnect", …)` (`pages.rs:153-169`).
- **READ** The enum↔index maps are manual: `FullscreenAutoHide` → segment index in `pages.rs:171-176` and again in `update_general` (`pages.rs:980-985`), and back in `fullscreen_changed` (`settings_window.rs:785-799`); `MotionSpeedTier` → index in `update_general` (`pages.rs:994-999`) and back in `motion_changed` (`settings_window.rs:845-858`); dormant presets → index in `pages.rs:311-316` and `989-991`.
- **READ** `pages.rs:970-1010` is a second, hand-written apply path for every General setting, in addition to the model setter and the machine diff. A setting therefore has three apply implementations (model, native control, machine).
- **MEASURED** The lead's 670 lines/control is consistent with this: `settings_window*` is 10,793 lines for 3 panes/16 controls (`wc -l`).

**Bug class:** "forgot to wire one of the six places". It produces exactly the control-level symptoms the brief describes: a control renders but writes nothing, a config change does not update the control, an enum maps to the wrong segment. The user's clipped General page is a *layout* list that has the same hand-maintained shape; the direct suspect is the staged layout in `settings_window.rs` (§8), but a per-control list generated in one place would have made the missing row impossible to express in either layer.

**Root cause:** settings are described by code in six places instead of by data in one.

**Target design:** `SETTINGS: &[SettingDef]` (§7.2) with `key, pane, section, order, label, caption, control, default, validate, apply`. The native pane loops over the slice, creates rows from `Control`, binds one `settingChanged:` callback by `sender.identifier()` index, and `update_pane` loops over the same rows. Enum variants live in the descriptor (`Control::Segmented(&[Variant])`), so the two index maps disappear.

**Estimated effect:** ~670 lines/control → ~100–150; 16 controls → −8,000 to −9,000 lines in the Settings UI is too optimistic because views/layout remain; realistic deletion is **1,200–2,000 lines** (build + update + callbacks + model setters) and **8–10 sync points per setting → 1 row**. Migration risk: medium; port one pane at a time and keep the old callbacks for the others.

**Verify:** registry-driven snapshot test: for each descriptor, build the control, set a value, assert the model and machine see it; a compile-time exhaustiveness test (every `Control` variant handled).

---

### 03-F9 — No validation, schema version or repair reporting; `selected_calendar_ids` is dead

**Severity: P2**

**Evidence**
- **READ** `AppConfig` has no `validate`; `from_toml_str` (`config.rs:154-156`) accepts any value the TOML types allow. `hover_delay_ms = 999999` and `deep_dormant_secs = 0` are accepted; the machine uses them directly (`notch_config`, 122-131). Ranges exist only in `SettingsModel` setters (`settings.rs:20-32`, `395-403`, `426-434`).
- **MEASURED** `selected_calendar_ids` (`config.rs:94`) is read nowhere: `grep -rn` → definition, `Default`, and three tests. It is persisted, round-tripped and asserted, but no code filters calendars by it.
- **READ** Unknown keys are silently ignored (serde default; the test at `config.rs:105-130` explicitly feeds `future_v2_option`). There is no `config_version`, no migration table, and no `ConfigLoadStatus::Repaired` variant; a corrupt file is replaced by defaults on load and silently overwritten on the next save (no `.bak`).
- **READ** `ConfigLoadStatus::RecoveredFromCorrupt` carries only a `String` reason (`config.rs:184-200`); the app prints it to stderr (`main.rs:1077-1082`) and continues. A user with a typo gets default settings with no visible notice and no log in `Glance.log`.

**Bug class:** hand-edited or partially migrated config silently changes product behaviour; a dead field looks supported; a typo silently does nothing. Also makes the "0 deep dormant" test-only value indistinguishable from a user value.

**Root cause:** validation lives in the editing UI (the last writer before persistence) instead of at the schema boundary (load and save).

**Target design:** registry ranges + `AppConfig::validate(&self) -> Vec<Repair>` that clamps and reports; `ConfigStore::load_or_default` returns `Loaded { config, repairs }`; the app logs `config: repaired hover_delay_ms 999999 -> 600` at WARN into `Glance.log`; a `schema_version` field gates migrations. Delete `selected_calendar_ids` or wire it to `CalendarState` (it is currently a lie).

**Estimated effect:** ~30 lines of validation generated from the registry; removes a silent-data-loss path. Migration risk: low.

**Verify:** test that each out-of-range value is clamped and reported; test that a removed key is reported, not ignored.

---

### 03-F10 — Effect ordering is convention, and 40 commands have three runners with different semantics

**Severity: P2**

**Evidence**
- **READ** `expand` (`machine.rs:2187-2215`) emits `ResizeOverlay → SetOverlayInput → ShowOverlay` by push order; `prewarm_for_wake_surface` emits `ResizeOverlay` then `PrewarmOverlay` (`2378-2385`); `pending_airdrop_drop` is flushed after the show (`2209-2213`). The tests assert the order: `notch_machine.rs:266-285` (resize before prewarm), `airdrop_drop.rs:165-181` (`resize < show < share`).
- **MEASURED** `PlatformCommand` has 40 variants (`platform.rs:301-449`); `TimerKind` 9. They are executed by (a) `NotchShellState::apply_command` (`notch_shell.rs:1147-1260`), which intercepts 8 commands and forwards the rest; (b) `glance-app` `raw_sink` (`main.rs:1548-2015`), which handles 35 and ignores timers; (c) `FakePlatform::execute` (`platform.rs:632-731`), which records a 20-field state. `BackgroundMode` adds a fourth filter (`background.rs:61-70`).
- **READ** `ReleaseGpuSurface` means "hide and release the device" in the UI/app and "park" in the fake; `TrimEphemeralCaches` is handled by both the UI (clear pixels) and the app (trim) — a two-stage pipeline with hand-maintained split.
- **MEASURED** `effects.push` appears 70 times; the only thing preserving order is that `Effects` is a queue (`rune-core/machine.rs:88-104`). There is no `EffectBatch` constructor for "reveal expanded" or "collapse to warm".

**Bug class:** a new or reordered command silently breaks a visual invariant that was only ever asserted by a test, e.g. a share sheet anchored to a panel that has not been resized yet, or a prewarm on the old canvas. The app and fake can disagree without any test failing.

**Root cause:** effects are untyped messages; sequence knowledge lives in the caller and in tests.

**Target design:** split at the seam and make order structural:

```rust
pub enum Effect {
    Ui(UiEffect),          // timers, blur, pixel caches
    System(SystemEffect),  // panel, display, keys, services
    Persist(AppConfig),
    Log(&'static str, &'static str, &'static str),
}
impl Effect {
    pub fn reveal_expanded(dims: (f32, f32)) -> [Effect; 4]; // resize, input, show, mount
    pub fn enter_warm() -> [Effect; 4];
    pub fn collapse_to_pill(pill: PillKind) -> [Effect; 5];
}
```

One runner in the app `match`es `Effect` once (the compiler forces every variant), and `FakePlatform` records `Vec<Effect>` rather than mirroring 20 fields. `BackgroundMode` filters `Effect::System(Keys|Shortcut)` in one place.

**Estimated effect:** −80 to −150 lines of repeated push sequences; one runner instead of three; the fake loses ~150 lines of 20-field mirror. Migration risk: medium; introduce `Effect` as a wrapper around `PlatformCommand` first, then move `UiEffect`s.

**Verify:** an order test per `reveal_*` constructor; delete the ad-hoc `resize < show < share` assertions because the constructor makes them impossible to reorder.

---

### 03-F11 — The "platform seam" is hypothetical in production: one real adapter, and production bypasses it

**Severity: P2** (the brief's question 2; maintenance and test-fidelity cost)

**Evidence**
- **MEASURED** `PlatformBridge` has exactly two methods (`displays`, `execute`, `platform.rs:455-461`). Implementations: `FakePlatform` (`:627`) and `PersistingFakePlatform` in a test (`tray_and_config_session.rs:276`). **No production implementation.**
- **MEASURED** `NotchSession` (the coordinator that pairs a machine with a bridge) is referenced only in tests: `grep -rn NotchSession crates/glance-app/src crates/glance-ui/src crates/glance-macos/src` → nothing. Production owns `NotchMachine` directly inside `glance_ui::NotchShellState` (`notch_shell.rs:75`) and dispatches commands to `raw_sink` (`main.rs:1548`).
- **READ** Depth: the trait is 2 methods, but the real interface is the 69-variant `PlatformEvent` + 40-variant `PlatformCommand` + their ordering. Behaviour per unit of interface is low — it is a message bus, not an abstraction over a platform capability. Commands carry core domain payloads (`ShelfEntry`, `DecodedArtwork`, `MediaTrack`, `ShareFileSpec`), so the "platform" knows the domain.
- **READ** The fake's 20 fields (`platform.rs:464-486`) are a second model of the app's side effects; e.g. `overlay_visible`, `gpu_parked`, `surface_warm`, `passive_edge_monitor_enabled`, `overlay_input`, `exclude_from_capture`, `menu_bar_icon_visible`, `shelf_paste_shortcut_registered`. The app's real state lives in `OverlayHandle`, `EDGE_MONITOR`, `STATUS_ITEM`, `SHELF_PASTE_SHORTCUT_REGISTERED` and is not comparable.
- **INFERRED** The tests prove the machine's *intent* against the fake's interpretation, not the shipped behaviour. A regression where the app's `ShowOverlay` omits `cmd_overlay.show()` would pass every core test. The 48 source-text guards exist partly to cover this gap.

**Bug class:** seam drift. The fake and the app agree today by inspection; any new command is implemented twice (three times with the UI), and one can be missed without a failing test. `ScheduleTimer` is a no-op in the app (`main.rs:2014`) but meaningful in the fake — the fake is more capable than production.

**Root cause:** the seam was designed for a test double, then production never adopted it.

**Target design:** either (a) delete the trait and rename `FakePlatform` to `TestRig`, and test the machine against a pure `Vec<Effect>`; or (b) make production implement `PlatformBridge` and delete `raw_sink`/`apply_command` as separate dispatchers. (a) is smaller and honest; (b) is better if you want one runner. Do not keep the current middle state.

**Estimated effect:** (a) −300 lines (`FakePlatform`'s mirrors replaced by an effect log) and −80 (`NotchSession`); (b) −400 lines of app match if it becomes the single adapter, but +structs. Migration risk: low for (a), medium for (b).

**Verify:** if (a), effect-log assertions replace 20 getters; if (b), a compile-time check that no `PlatformCommand` is handled outside the adapter.

---

### 03-F12 — `enforce_hover_wake` post-processes one command because the modal invariant is not in the transitions

**Severity: P2**

**Evidence**
- **READ** `enforce_hover_wake` (`machine.rs:596-614`) iterates every effect and rewrites `SetPassiveEdgeMonitor { enabled: true }` to false when `hover_wake_allowed()` is false, injecting a `HoverTrace` for each. It only handles this one command; `SetPassiveEdgeFocus`, `ShowOverlay`, `PrewarmOverlay`, `RequestOverlayKeys`, and `SetShelfPasteShortcut` are not gated by it.
- **MEASURED** Eight `SetPassiveEdgeMonitor` emission sites (`machine.rs:964, 1016, 1892, 1928, 2194, 2286, 2322, 2347`) rely on the rewriter. `on_settings_opened` (1886-1892) already sets it false explicitly, so the gate is defensive duplication.
- **READ** The commit message `42d92a0` calls this "Structural gate: enforce_hover_wake rewrites every SetPassiveEdgeMonitor arm to a disarm … so deep park, media and display paths cannot bypass the suspension." It is a better patch than eight manual checks, but it is still a post-hoc normalizer: the effects list briefly contains an invalid command, and traces log a decision that the transition did not make.

**Bug class:** invariant enforced at the output boundary for one command only; a new "arm-like" command (e.g. a future edge monitor variant) bypasses it. Also makes traces ambiguous: "monitor arm, warm-dormant" may be logged after a transition that wanted to arm while Settings was open.

**Root cause:** `settings_open` and `display_suspended` are orthogonal flags with no single derive; every transition that arms must remember them.

**Target design:** delete the rewriter; make the only way to arm a monitor a method that returns `Option<Effect>` based on a derived `HoverGate`:

```rust
fn hover_gate(&self) -> HoverGate { // Allowed | Blocked(SettingsModal) | Blocked(NoDisplay) }
fn arm_monitor(&self) -> Option<Effect> { self.hover_gate().allowed().then(|| Effect::SetPassiveEdgeMonitor(true)) }
```

All eight sites call `self.arm_monitor()`. The trace is emitted by `arm_monitor` with the actual decision, once.

**Estimated effect:** −20 lines, 8 sites → 1 helper, no duplicate trace. Migration risk: low. **Verify:** `debug_assert!(!effects.iter().any(is_arm_monitor) || gate.allowed())` after every dispatch; delete `enforce_hover_wake`.

---

### 03-F13 — `has_pending_timers` omits the Preview timer and is used as a "zero timers" proof

**Severity: P3** (latent assertion bug)

**Evidence**
- **READ** `has_pending_timers` (`machine.rs:385-394`) checks hover enter, synthetic, hover leave, deep dormant, gpu release, calendar, media, battery — **not** `pending_preview` (which exists at 171 and is armed at 1419-1426). `pending_preview` is included in `cancel_all_timers` (2451-2460), so teardown paths are correct, but the predicate is not.
- **MEASURED** It is used as a zero-timer assertion in `notch_machine.rs:423,443` and `glance-ui/tests/wake.rs:102`. A future test that previews and then asserts "no timers" would pass while a PreviewToggle is armed.
- **READ** The same predicate is separate from the UI's `pending_timers()` (`notch_shell.rs:1443`), so there are two answers to "are timers pending?".

**Root cause:** hand-written list again; the timer kind list is duplicated (F6).

**Target design:** `has_pending_timers` becomes `!self.deadlines.is_empty()` from F6. **Verify:** a test that previews and asserts `has_pending_timers()`.

---

### 03-F14 — Observability: no transition log, no production Settings log, wake trace to stderr, three loggers

**Severity: P2** (the user's bug was undiagnosable; this is why)

**Evidence**
- **READ** `diag::log` (`diag.rs:52-67`) is the only product log; it has 5 call sites in `machine.rs`, all media/calendar (`675, 691, 1727, 1739`, plus `notch_shell.rs` calendar trace). There is no log for phase transitions, timer arm/fire/cancel, Settings open/close, config apply/save, or hover decisions (those go through `PlatformCommand::HoverTrace` → `glance-app/src/hover_log.rs`, a separate async writer).
- **READ** `GLANCE_WAKE_TRACE` output is `eprintln!` (`notch_shell.rs:1377-1379`); a Finder-launched bundle has no stderr, so the one artifact meant to diagnose reveal latency is lost. `SettingsSession` logs only through `session_log` for `.dev` bundles or `GLANCE_DEV_DIAG` (`settings_window/session_log.rs:12-17`), to a second file.
- **MEASURED** Four logging channels: `Glance.log` (diag), `GlanceDev.log` (session_log), `hover.log` (hover_log), stderr (wake trace, config errors, many `eprintln!`). The user's clipped General page left nothing in `Glance.log` (the brief says this explicitly).
- **READ** There is no ring buffer of the last N state transitions a user could attach to a bug report; `WakeTrace` is the only ring and it is latency-only.

**Bug class:** every "it didn't work" report requires reproducing on the maintainer's machine. The 157-entry ledger is evidence: many entries had to be proven red by editing source or running live harnesses.

**Target design:** one logger (`Glance.log`) with categories (`state`, `hover`, `config`, `settings`, `timer`) and a bounded in-memory ring dumped on demand (menu item "Copy diagnostics"). `step` emits `Log` effects for every phase/surface/hold/deadline change with stable tokens; the app writes them off-thread like `hover_log` already does. Settings gets `settings: open tab=general phase=warm`, `settings: build gen_start…gen_end`, `settings: clipped row=animation-speed reason=…` (the last is the missing evidence for the user's bug).

**Estimated effect:** +150 lines of logging, −a whole class of support round-trips. Migration risk: low. **Verify:** reproduce the Settings clipping in a dev build and find the reason in `Glance.log`.

---

### 03-F15 — `SettingsSession` has two implementations of the same sampling scheduler; the tested one is not the shipped one

**Severity: P2**

**Evidence**
- **READ** `poll_with_auto` (`settings.rs:1302-1338`) and `telemetry_due` + `apply_full_sample`/`apply_light_sample` (`1233-1298`) implement the same settle/rapid/auto priority logic twice. `poll` (`1208-1211`) calls the former.
- **MEASURED** Production uses `telemetry_due` (`settings_window.rs:1451`) and `apply_*_sample` (`2642-2645`); `grep -rn "\.poll(" crates/glance-macos/src crates/glance-app/src` shows only `main.rs:2315` for the Rune overlay poll, not the Settings session. `session.poll` is used only in `settings_session.rs` tests.
- **READ** `sample_now`/`apply_full_sample` duplicate the unaccounted-baseline + peak update (`1016-1035` vs `1268-1280`); `sample_light`/`apply_light_sample` duplicate the field merge (`1039-1058` vs `1282-1298`).
- **INFERRED** A bug fixed in one copy (e.g. the REG-110 duplicate-show guard) can be absent from the other; the test suite exercises the non-shipped path for the scheduler, and the shipped path only through deferred tests (REG-070/081), which is thinner.

**Bug class:** "the tested code is not the shipped code" — a variant of the brief's concern. It also doubles the mental model of three deadlines.

**Target design:** one `TelemetrySchedule { settle: Option<f64>, rapid: Option<f64>, auto: Option<f64> }` with `plan(now) -> Option<TelemetryPlan>` and `advance(now)`; both the synchronous test path and the deferred production path use it (the synchronous path is just "plan + sample inline"). Delete `poll`/`poll_with_auto` or make them thin test helpers over `telemetry_due` + `apply_*`.

**Estimated effect:** −70 to −100 lines; one scheduler. Migration risk: low. **Verify:** the existing settings_session suite runs against the shared schedule.

---

### 03-F16 — `media_active` is a parent-held cache of `MediaState`; two event variants exist only to set it

**Severity: P3**

**Evidence**
- **READ** `media_active: bool` (`machine.rs:152`) is updated by `MediaState::on_playback_*` return values (`1674-1720`) and by `PlatformEvent::MediaActivityChanged` (`1665-1672`). `MediaState` already stores `track` + `pending_pause_grace`; the "desired active" is a pure function of `track.playback_state`, `pause_idle_grace`, and `currently_active` (`media.rs:1134-1157`).
- **MEASURED** `PlatformEvent::MediaActivityChanged` and `BatteryAlertChanged` are never constructed in production: a scan of every `PlatformEvent::Variant` outside tests and outside `machine.rs`/`platform.rs` finds only `MediaActivityChanged` with zero; `BatteryAlertChanged` appears only in a doc comment in `battery.rs:300`. They are 2 of the 69-event public surface that exist for tests.
- **READ** `has_live_activity()` = `media_active || battery.has_active_alert()` (`363-365`); `should_show_compact_pill` adds display/fullscreen (`512-514`). The truth for the pill is spread across three places.

**Bug class:** a derived value that can disagree with its source. If `media_active` is set true by a test event with no track, `now_playing_bundle_id` returns None but `should_show_compact_pill` is true, so the pill shows an empty card; `set_phase_for_scene` does exactly this (`568`).

**Root cause:** `MediaState` returns `desired_active` instead of owning its own "active" projection, so the parent must cache it to preserve pause-grace semantics across calls.

**Target design:** `MediaState::pill(&self) -> Option<Pill>` (track + state + grace) and `Machine::pill_activity = media.pill().is_some() || battery.alert()`, computed on read. Delete `media_active` and the two test-only events (or mark them `#[cfg(test)]`). `set_phase_for_scene` builds a real `MediaState` scene instead.

**Estimated effect:** −1 field, −2 event variants, −8 assignments. Migration risk: low. **Verify:** the media suites already cover pause grace; add an assertion that `should_show_compact_pill() ⇒ media.track().is_some() || battery.alert()`.

---

### 03-F17 — `settings_open` gates only hover; Toggle/Preview/Drag/Paste still reveal over Settings

**Severity: P2**

**Evidence**
- **READ** `settings_open` is consulted in `hover_wake_allowed` (`480-482`), `on_pointer_entered` (`1111`), `on_pointer_wake_armed` (`1023`), `prewarm_for_wake` (`2360`), `enforce_hover_wake` (`601`). It is **not** consulted in `on_toggle` (`1384`), `on_preview` (`1411`), `on_drag_wake` (`1230`), `on_drop_session_changed` (`1237`), `on_shelf_*_pasted` (`1530-1613`), or `on_tray_action(ToggleGlance)` (`1948`).
- **READ** `settings_hover.rs:57-78` explicitly toggles the notch while Settings is open and expects it to open; `notch_machine.rs:1300-1303` previews while Settings is open.
- **READ** The comment on `on_settings_opened` (`1874-1877`) says "the notch is not in use, so release its Rune device and suspend the hover wake" — a narrower claim than the invariant the code and docs imply. `OpenSettings` hides the overlay (`main.rs:1953-1957`), but a subsequent Preview re-shows it.

**Bug class:** a modal gate that applies to one input class. The next feature (a keyboard shortcut, a deep link, an onboarding reveal) will bypass it unless its author remembers `settings_open`. It is the same shape as F12: an invariant that is not in the type or a single predicate.

**Root cause:** "Settings is modal" is not modeled as a mode; it is a bool consulted ad hoc.

**Target design:** `Modal { None, Settings { preview_allowed: bool } }` and one `fn reveal_allowed(&self, cause: RevealCause) -> bool` consulted by every reveal path. Product decision needed: is Preview intentionally allowed over Settings? (see §9). If yes, the rule is "Settings modal + cause Preview → allowed, but the preview hold is cancelled on close and collapses" (F2). If no, `on_preview` returns early when `settings_open`.

**Estimated effect:** one predicate instead of five scattered checks; F2 fixed as a consequence. Migration risk: low but behaviour-visible; requires the user's decision.

**Verify:** table test: for each `(modal, cause)` pair, expected allow/deny; assert no `ShowOverlay` effect is produced for a denied cause.

---

### 03-F18 — The app keeps a second, wrong phase truth (`live_phase`)

**Severity: P3**

**Evidence**
- **READ** `encode_phase`/`decode_phase` (`main.rs:1055-1071`) map `NotchPhase` to `u8` for an `Arc<AtomicU8>`.
- **READ** `PlatformCommand::ShowOverlay` stores `encode_phase(NotchPhase::CompactPill)` (`main.rs:1580`) unconditionally, although `ShowOverlay` is emitted by `expand()` (Expanded) and `enter_compact_pill()` (Compact). `ExpandedNotch` is stored only on `RequestOverlayKeys` (`main.rs:1660`), which happens only for the Shelf tab. A hover-expanded Home notch therefore leaves the atomic at `CompactPill`.
- **READ** The atomic is read only by the Settings telemetry sampler (`main.rs:1358-1361`), and the resulting `MemoryTelemetry.phase` is overwritten by `SettingsModel::update_telemetry` with `notch_phase` (`settings.rs:524-528`). It is a redundant truth that is also wrong; its only effect is on the sampler's internal labeling.

**Root cause:** the off-main-thread sampler cannot borrow the machine, so a mirror was added instead of passing the phase with the sample request.

**Target design:** delete the atomic and `encode/decode`; pass the live phase into the sampler closure through a value read on the main thread when the sample is requested (the Settings host already gets `notch_phase` via `sync_from_notch`). **Estimated effect:** −40 lines, one fewer truth. **Verify:** delete; existing settings tests already assert the authoritative phase.

---

### 03-F19 — The `Cmd+V` registration has three truths: machine bool, app atomic, native registration

**Severity: P2**

**Evidence**
- **READ** `NotchMachine::shelf_paste_shortcut_registered: bool` (`machine.rs:183`) is set true by `register_shelf_paste_shortcut` (`2219-2225`) and false by unregister (`2228-2234`); it is an invariant `== (phase == Expanded && pointer_inside)`, re-established by `sync_shelf_paste_shortcut` at 10 call sites (`1053, 1071, 1088, 1093, 1105, 1132, 1183, 1196, 1908, 1971`).
- **READ** `ShelfPasteShortcut` (hotkey controller) owns the real token and a sticky `failure` (`hotkey.rs:62-124`). If registration fails (conflict), the controller returns `Failed` and never retries; the machine's bool is already true. The app mirrors native state in `SHELF_PASTE_SHORTCUT_REGISTERED` (`main.rs:1671-1690`).
- **READ** `PlatformEvent::ShelfPasteHotkeyPressed` is accepted only when `is_expanded() && pointer_inside && shelf_paste_shortcut_registered` (`machine.rs:1462-1465`). After a conflict, the chord never fires, so the machine's `true` is harmless for that path but makes `is_shelf_paste_shortcut_registered()` lie to tests and any future consumer. The only user-visible signal is an `eprintln!` (`main.rs:1684-1687`) lost in a bundled app.
- **History** REG-047 (`docs/regressions.md:58`): "the ⌘V hotkey leaked after tracker reset". Commit `714f204`/`b453…` added the scoped registration; ADR 0003 §"Cmd+V is borrowed" specifies the lifecycle.

**Bug class:** a boolean belief about a fallible external registration. Every new collapse/expand path must call `sync_` (10 sites today, and REG-047 was one missing call). Failure is invisible.

**Target design:** the registration outcome is an event/effect: `SetShelfPasteShortcut { enabled }` becomes `RequestShortcut { on: bool }` and the adapter answers `PlatformEvent::ShortcutChanged { registered, error }`; the machine stores `ShortcutState { Registered, Failed(reason), Released }` and derives `is_registered()` from it. Or, if the hotkey controller is moved into the machine (it is pure), the machine owns it directly and the bool disappears.

**Estimated effect:** −1 bool, −10 sync calls; the failure becomes observable. Migration risk: low–medium (app adapter gains one callback). **Verify:** a test where the backend refuses, then a hover: `is_registered()` is false and the Shelf tab still pastes.

---

### 03-F20 — `contrast.rs` has an unannotated test and two implementations of WCAG math

**Severity: P3**

**Evidence**
- **READ** `tinted_chip_text_clears_the_text_floor_with_capture_margin` (`contrast.rs:707-727`) has **no `#[test]` attribute**, so it never runs. The external test `tests/contrast.rs` enforces the 4.5 floor, but the 4.6 capture-margin check in that function is dead. The comment at 684-686 explains why the margin exists (REG-064: a light sage pair measured 4.4955 on captured P3 pixels while the source pair measured 4.59).
- **READ** Two parallel implementations: `Srgba`/`contrast_ratio`/`TEXT_MIN`/`LARGE_TEXT_MIN`/`NON_TEXT_MIN` (`12-81`, f32, notch) and `Rgb`/`rgb_contrast_ratio`/`Element::minimum` (`124-176`, f64, Settings). The luminance and compositing formulas are duplicated; the thresholds are duplicated.
- **READ** `settings_pairings()` (`389-660`) is a hand-maintained list of 80+ rows (the test asserts `len() >= 80`): a new control or state must be added by hand, exactly the registry problem in another form.

**Bug class:** a guard that silently stops guarding (dead test), and two standards that can drift.

**Target design:** one generic `Color` over `f32`/`f64` (or just f64), one `contrast`, one threshold table; `#[test]` the chip margin. Generate pairings from the palette roles where possible; keep the explicit list for visual states but assert coverage against the control registry.

**Estimated effect:** −60 to −90 lines; restores a live REG-064 margin check. Migration risk: low. **Verify:** rename the function with `#[test]` and watch it fail/pass.

---

### 03-F21 — `focus.rs` encodes a 3-phase session as `Option` + `bool`

**Severity: P3** (cleanup)

**Evidence**
- **READ** `SettingsFocusSession { previous: Option<FrontmostApp>, invalidated: bool }` (`focus.rs:136-140`); `phase()` maps to `SettingsFocusPhase::{Idle, Held, Invalidated}` (`150-158`). The illegal `(Some, true)` combination is prevented by convention in `begin` (`166-173`) and `user_switched` (`176-183`), not by the type.
- **READ** `closed` clears both (`186-190`). Six tests cover the transitions (`tests/focus.rs`), so the behaviour is well guarded; the cost is that a future setter can create the illegal pair.

**Root cause:** the enum exists but is derived; the fields are the truth.

**Target design:** `enum Session { Idle, Held(FrontmostApp), Invalidated }`, methods `begin/closed/user_switched` mutate the enum. `phase()` becomes a match. **Estimated effect:** −10 lines and one illegal state removed. **Verify:** existing tests compile with a `phase()` shim.

---

### 03-F22 — Scene/test hooks bypass every invariant from inside the product

**Severity: P3**

**Evidence**
- **READ** `set_phase_for_scene` (`machine.rs:554-581`) writes `phase`, clears `hovered/pointer_inside/drop/fence/settings/share/display/fullscreen`, sets `media_active = matches!(phase, CompactPill)`, dismisses battery, clears all five pending timers, bumps five Seqs, and sets `gpu_released` from the phase. It is the only way to construct `CompactPill` without media. `set_drop_for_scene`, `set_drop_rejection_for_scene` (`353-361`), and `MediaState::set_for_scene`, `ShareState::set_for_scene` do the same for their domains.
- **MEASURED** 21 call sites of `*_for_scene` across core/UI/app (mostly `--scene` screenshot definitions in `main.rs:900-1000`).
- **READ** The setters are `pub` and compiled into the shipping binary; a `--scene` run is a normal process with test state. This is a small instance of the brief's "test modes inside the product".

**Bug class:** a second constructor with different invariants. Any bug fixed in the real transitions can be absent here, and screenshot evidence may show a state the product cannot reach.

**Target design:** a `State::scene(SceneSpec)` constructor that builds a valid state (including a real `MediaState` track) and then runs the normal `reconcile`; or move scenes behind `#[cfg(feature = "scene")]`. **Estimated effect:** −40 lines of field poking; scenes become reachable states. **Verify:** `State::check()` on every scene.

---

### 03-F23 — `hover_wake_in_fullscreen` is a test-only policy in `NotchConfig`

**Severity: P3**

**Evidence**
- **READ** `NotchConfig.hover_wake_in_fullscreen` (`machine.rs:68-72`) is hard-coded `true` in `AppConfig::notch_config` (`config.rs:127-129`), is not in `AppConfig`, has no Settings control, and is set only by tests (`hover_rearm.rs:254-259`). It exists to keep the "separate policy" test (`hover_rearm.rs:250-298`) meaningful after the REG-028 fix.
- **READ** `synthetic_hover_allowed` (`498-501`) is the only consumer.

**Root cause:** a product policy and a test policy share a struct.

**Target design:** move it to a `HoverPolicy` passed to the machine (or a `#[cfg(test)]` field), or promote it to a real setting with a UI row. **Estimated effect:** −1 config field or +1 setting; clarity. **Verify:** the policy test constructs the policy explicitly.

---

### 03-F24 — Every Settings edit fsyncs the config file on the UI thread, uncoalesced

**Severity: P2**

**Evidence**
- **READ** `SettingsModel::set_*` emits `SettingsAction::ConfigChanged` on each change (`settings.rs:395-493`); the app dispatches `ConfigUpdated`; `on_config_updated` always ends with `SaveConfig` (`machine.rs:2052-2054`); `ConfigStore::save` writes a temp file, `sync_all`, and renames (`config.rs:265-313`).
- **READ** The hover slider is continuous and snapped to 50 ms (`settings_window.rs:801-812`), so dragging across the range can issue up to 12 writes; the stepper `nudge_hover` does the same per click (2703-2715). Each write is a full TOML serialize + fsync + rename on the main thread, inside an AppKit action.
- **READ** A failed write only `eprintln!`s (`main.rs:1942-1947`); the user sees the control move and the value revert on next launch with no log.
- **INFERRED** The lead already measured the Settings interaction budget at 12–17 ms/1–2 dropped frames; fsync on the main thread is a plausible contributor and a durability/UX hazard (write amplification, SSD wear, beachball on a busy disk).

**Bug class:** persistence coupled synchronously to every UI tick. Also two writers (Settings and tray) can race with whole-struct saves, and the last writer wins silently.

**Target design:** a dirty flag + debounce (e.g. 300 ms idle, flush on window close and app quit), written by a serial background writer like `hover_log` already uses; `SaveConfig` becomes `MarkDirty(AppConfig)` and the store coalesces. On failure, retry once and log to `Glance.log`.

**Estimated effect:** writes per drag 12 → 1; main-thread fsyncs 0; −risk. Migration risk: low. **Verify:** count `ConfigStore::save` calls during a slider drag (instrument) and assert 1; kill the app mid-debounce and assert the last committed value is either old or new, never truncated (atomic rename already guarantees this).

---

### 03-F25 — The regression programme is mostly source-text greps; it encodes the missing structure

**Severity: P2** (correctness process; the ledger is the main safety net and it is brittle)

**Evidence**
- **MEASURED** `crates/glance-core/tests/regression_guards.rs`: 1,673 lines, 48 `#[test]` functions, **81** `read("…")` loads of product/scripts, **203** `.contains(` assertions. `reg_000_every_ledger_entry_has_a_resolvable_tagged_test` (1,169-1,320) walks all 157 ledger rows, resolves every cited file/test and rejects orphan `REG-` markers — a genuinely good meta-test.
- **READ** Behavioural guards (assert pure helpers, not source text): `reg_170` (activation matcher), `reg_172` (away tier matcher), `reg_174` (free-region search), `reg_175` (teardown predicate), `reg_176`/`reg_178` (no-go predicates), `reg_158` (`active_line` matcher), `reg_181` (restore-before-exit scanner), `reg_185`/`reg_187` (calibration record shape). Roughly a dozen.
- **READ** The rest assert product source or shell text: `reg_056` (three call sites exist), `reg_072` (frame computed before show), `reg_073`/`080`/`090` (forbidden renderer strings), `reg_074` (controller released), `reg_079` (titlebar band string), `reg_093` (no re-exec), `reg_095` (display-link metric string), `reg_101`/`102`/`103`/`104`/`107`/`108`/`109` (harness policy), `reg_129` (watchdog string), `reg_142` (no `AtomicBool` in an observer), `reg_143` (every `#[unsafe(method…)]` body has `guarded`/`catch_unwind`), `reg_144`/`145`/`146`/`147`/`148` (Settings build/geometry/latency/ceiling), `reg_151`/`152`/`153` (data root, bundle id, hover log), `reg_179`–`191` (gate/calibration/identity/hidden-window rules). That is ~36 of 48.
- **READ** `reg_143` is the best of the source guards: it parses every AppKit callback and requires a guard, which is close to a lint. `reg_142` greps for `AtomicBool`/`swap(true` inside one function; an equivalent bug written with a `Cell<bool>` or a `OnceLock` passes. `reg_145` greps `first_show`; the boolean is the design flaw, not the string. `reg_109` greps the version string in three files instead of using `env!("CARGO_PKG_VERSION")`.
- **INFERRED** The density of source guards is a direct measure of how many invariants the code cannot express. Every guard is a bug that was fixed by editing a line and then pinned to that line.

**Bug class:** guards that pass on a reformat and fail on a rename; guards that protect the *spelling* of a fix rather than its behaviour; guards that cannot generalize to a new path. When the code is refactored, the guards must be edited in lockstep, which creates pressure to keep the old shape (the file itself is a ratchet).

**Root cause:** no `State::check`, no typed lifecycle (`Drop` for hosts, `Option<Geometry>` for first-show, `Version` from `env!`), no module-boundary lint. The code offers nothing small and executable to assert, so tests assert text.

**Target design / what becomes unnecessary**
- `reg_145` (first-show boolean) → `Option<WindowGeometry>` owned by the window; delete the grep.
- `reg_072`/`reg_079` (layout order) → a single `WindowLayout::place_then_show()`; the order is in one function, tested behaviourally.
- `reg_144` (failed build teardown) → `SettingsHost` with `Drop` + `teardown()`; a leaked controller is impossible.
- `reg_056` (Calendar recheck on 3 paths) → one `PaneLifecycle::on_appear()`; three call sites become one.
- `reg_073`/`080`/`090` (no Rune/Metal in Settings) → a crate dependency rule (`deny`/CI), not a test.
- `reg_109` (version labels) → `env!("CARGO_PKG_VERSION")`; no string to check.
- `reg_146` (latency origin) → a `RequestStamp` type carried through the build.
- `reg_153` (hover log off-thread) → a `Logger` type whose only constructor is the bounded writer; test the writer behaviourally.
- `reg_142` (store-change coalescing) → a behavioural test with two notifications, not a `AtomicBool` grep.
- Keep: the harness-safety family (`reg_170`–`191`) — those are real external-world rules that cannot be typed; the ledger meta-test; and `reg_143`'s guard-coverage idea (turn it into a proc-macro or lint).
- **ESTIMATE** ~40 source greps → ~10 behavioural/meta tests; `regression_guards.rs` 1,673 → ~500–700 lines. The ledger stays at 157 entries; the migration is to change each entry's evidence from a grep to a behavioural test.

**Verify:** for each removed guard, write the smallest test that fails on the old design and passes on the new one; keep `reg_000` so no ledger entry loses its evidence.

---

### 03-F26 — Error and panic paths: no panics in core, but errors are swallowed and invariants are only checked in tests

**Severity: P3**

**Evidence**
- **MEASURED** `lib.rs:1` `#![forbid(unsafe_code)]`; workspace lints deny `unwrap_used`, `let_underscore_must_use`, `dbg_macro` (`Cargo.toml:64-73`). `machine.rs`, `platform.rs`, `settings.rs`, `config.rs` contain **0** `unwrap()`/`expect(`/`panic!` outside tests. The whole core has exactly **one** `debug_assert` (in `calendar.rs:331`, `bounds.len() == 7`), and **none** in `machine.rs`, `settings.rs` or `config.rs`.
- **READ** Swallowed errors: `config.save` failure only `eprintln!` (`main.rs:1942-1947`); `ConfigStore::load_or_default` turns every IO error into defaults (`config.rs:237-262`); `diag::init` ignores `create_dir_all`/write failures (`diag.rs:38,46`); `diag::log` ignores open/write failures (`diag.rs:64-65`); `SettingsSession::emit` silently drops the action when no sink is installed (`settings.rs:1008-1014`); `hover_log` drops on a full queue by design (REG-153).
- **READ** `set_phase_for_scene` drops `battery.dismiss_alert()`'s effects (`machine.rs:569`) while the other call sites extend them (1801, 2338, etc.). The scene path also clears timers separately, so it is harmless today, but the type allows an effect to vanish.
- **READ** The invariants that matter are asserted only in tests: the random walks (`notch_machine.rs:1040-1093`, `multimonitor_fullscreen_bridge.rs:837-902`) and individual post-conditions. In a release build, an illegal combination is accepted silently; in a debug build it is still accepted (no asserts).

**Bug class:** a logic bug that violates an invariant does not fail fast in development; it travels until a visible symptom. And an OS/persistence failure is invisible in the field, so the user cannot report it.

**Root cause:** the state has no `check`, and error handling is `let _ =`/`.ok()` because the callers have nowhere to report to. This is consistent with the observability gap (F14).

**Target design:** (a) `State::check()` + `debug_assert!` in `step`, so every dev/test run is a property test; (b) treat `Effects` as `#[must_use]` and add `debug_assert!(effects.is_empty())` where an effect is deliberately dropped, or extend it; (c) route config/diag/settings failures to the one logger with a `WARN` category and a bounded retry; (d) a `Repair`/`Failure` type in `ConfigStore` instead of defaulting silently (F9).

**Estimated effect:** +80 lines of checks/logging, −an unknown number of field bugs. Migration risk: low. **Verify:** run the existing 2,400-event random walks with `check()` under `debug_assert`; they should pass, and a deliberately broken transition should panic in the test.

---

## 3. Hand-maintained invariants inventory

| # | Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|---|
| 1 | `shelf_paste_shortcut_registered == (phase == Expanded && pointer_inside)` | `machine.rs:183` field; 10 `sync_` calls (`1053,1071,1088,1093,1105,1132,1183,1196,1908,1971`); `hotkey.rs:83`; app atomic (`main.rs:1671`) | Cmd+V leaks or never fires (REG-047) | Derive from `holds.contains(POINTER) && phase.is_expanded()`; delete the bool |
| 2 | `monitor_enabled == (phase dormant \|\| phase pill) && !settings_open && !display_suspended` | 8 emission sites + `enforce_hover_wake` + random tests (`notch_machine.rs:1052-1057`) | Hover dead behind Settings; 120 Hz poll while idle (REG-021/029) | `arm_monitor()` helper on a derived `HoverGate` |
| 3 | `gpu_released`/`prewarmed_surface` are never both true | 10 + 10 assignments; `FakePlatform` mirror | Double release / missing surface (REG-023, #63) | One `Surface` enum |
| 4 | `dismissed ⇒ pointer_inside` | 11 assignments | Hover dead until an unseen leave (REG-025) | `Dismissal` value + assert |
| 5 | Expanded without a hold must have a leave deadline or explicit open | `on_toggle`, `on_preview`, `on_settings_closed`, `maybe_schedule_collapse` | Stuck open (F2) | `RevealHolds` + one `settle_phase` |
| 6 | `settings_open ⇒ no hover wake` | 5 checks + `enforce_hover_wake` | Wake over Settings | `Modal` + `reveal_allowed(cause)` |
| 7 | `display_suspended ⇒ phase == Deep && no timers` | `enter_suspended`, `reconcile_display_selection`, `on_settings_*` | F3; random-walk invariant | Derive phase from display, or preserve deep in Settings |
| 8 | `has_pending_timers` lists all timer kinds | `machine.rs:385-394` vs 9 `TimerKind`s | False "no timers" assertions | `deadlines.is_empty()` |
| 9 | Every `TimerKind` has a slot in the UI, a cancel arm, a poll entry | `platform.rs:19-40`; `notch_shell.rs:1262-1274,1336-1360,1464-1476` | Timer never fires or leaks (REG-047) | `Deadlines` in core |
| 10 | Every config field has a default, a range, a setter, a UI row, an apply arm, a test | `config.rs`; `settings.rs`; `settings_window.rs`; `pages.rs`; `machine.rs:1978-2056` | Setting silently ignored or reverts (REG-053; dead CTA #84) | Settings registry; key-set test |
| 11 | Fullscreen enum ↔ segment index | `pages.rs:170-175`, `976-985`; `settings_window.rs:784-799` | Wrong segment shown/chosen | `Control::Segmented(&[Variant])` |
| 12 | Motion tier ↔ segment index | `pages.rs:993-999`; `settings_window.rs:844-858` | Wrong speed shown | same |
| 13 | Deep-dormant preset ↔ popup index | `pages.rs:305-310`, `1000-1002`; `settings.rs:32` | Wrong preset | `Control::Presets` |
| 14 | Tab title/label written once | `settings.rs:562-577`; `views.rs:475`; `settings_window.rs:701-703`; `gate.rs:4966` | Sidebar/header/QA disagree | One `TabDef` |
| 15 | `media_active == media track active (with pause grace)` | `machine.rs:152`; `media.rs:1134-1157`; test-only `MediaActivityChanged` | Empty pill; ledger wrong | Derive from `MediaState` |
| 16 | `live_phase` atomic == machine phase | `main.rs:1055-1071,1580,1660` | Telemetry phase wrong (masked) | Delete |
| 17 | `SettingsSession` sync and deferred schedulers agree | `settings.rs:1233-1338` vs 1016-1058 | Tested path ≠ shipped path | One schedule |
| 18 | Effect order (resize→input→show; share after show) | `machine.rs:2187-2215,2366-2387`; tests `notch_machine.rs:266-285`, `airdrop_drop.rs:165-181` | Mis-anchored sheet / stale surface | Typed `Effect::reveal_expanded` |
| 19 | `APP_VERSION_LABEL == Cargo.toml version` | `settings.rs:111`; `Cargo.toml`; scripts | Wrong version in UI | `env!("CARGO_PKG_VERSION")` |
| 20 | Every regression ledger id has a tagged test and vice versa | `docs/regressions.md`; source markers; 48 guards | Ledger lies | Keep `reg_000`, but move file-layout greps to CI lint |

**Count:** 20 invariants, 6 of which are pure enum↔index/label duplication (11-14, 19), 5 are state-model duplication (1-5), 4 are "every field must be wired" (8-10, 17), 2 are ordering (18), 2 are policy/observability (6-7), 1 is build metadata (19). A registry + two explicit state axes removes/automatizes #1-5, #8-13, #15-17, #18 partially.

---

## 4. State inventory

`NotchMachine` has **38 fields**: 10 bools, 2 enums (`phase`, `active_tab`), 6 `Option<Attempt>`, 6 `Seq`, 3 `Option<Vec/String/DisplayGeometry>`, 5 sub-machines, 2 configs, 1 `DropState`, 1 geometry, 2 vectors.

**Illegal combinations the types allow.** Several are prevented only by convention; the ones marked `*` are reachable through a real UI path today:

- `* phase == ExpandedNotch && settings_open` — Preview/Toggle/Drag/Paste while Settings is open (F2/F17).
- `* phase == WarmDormant && display_suspended` — `SettingsOpened` from Deep while the display is suspended (F3).
- `* phase == WarmDormant && pending_deep_dormant.is_some() && display_suspended` — the close half of F3; breaks the "suspended ⇒ no timers" invariant.
- `* media_active && media.track().is_none()` — `set_phase_for_scene(CompactPill)` and the test-only `MediaActivityChanged` event.
- `phase == WarmDormant && gpu_released && prewarmed_surface` — both bools true; the 3-state resource machine permits a fourth.
- `prewarmed_surface && phase == ExpandedNotch` — expand clears it, but nothing in the type prevents it.
- `pending_preview.is_some() && phase != ExpandedNotch` — only arm order prevents it.
- `phase == DeepDormant && pending_deep_dormant.is_some()` — `cancel_all_timers` prevents it by hand.
- `shelf_paste_shortcut_registered && !(phase == Expanded && pointer_inside)` — 10 `sync_` calls prevent it; a failed native registration creates a *different* divergence (F19).
- `dismissed && !pointer_inside` — the historical REG-025 bug; now mostly avoided by `dismissed = pointer_inside`, but still type-legal.
- `share.is_active() && !phase.is_expanded()` — all share starts are from expanded paths, but the enum does not say so.

A `State::check()` catches every one of these; today none is checked outside the two random walks.

| Piece of state | Owner (declared) | Where duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| `phase: NotchPhase` | `machine.rs:136` | Inferred from `gpu_released`/`prewarmed_surface`; `live_phase` atomic; `telemetry.phase`; ledger label | Each handler writes it; no reconcile | High (F3/F4) |
| `active_tab` | `136` | UI tab capsule; `NotchShellState` renders from it | Set by SelectTab/drag/paste | Low |
| `hovered` | `138` | `pointer_inside`; paste result; `sync_shelf_paste_shortcut`; `notch_shell` uses `is_hovered` in native compact predicate | 21 assignments | **High** (F1) |
| `pointer_inside` | `141` | Real pointer; computed from tracker events | Enter/leave/wake-armed/settings | Medium |
| `drop: DropState` | `142` | `is_dragging()`; close fence; UI highlight (reads `drop()`) | `DropState::apply/clear` | Medium |
| `pending_airdrop_drop` | `145` | — | Flushed by `expand`; cleared by suspend/settings/force | Low |
| `dismissed` | `148` | Fence; `pointer_inside` at 3 sites | Unbounded; see F1 | **High** |
| `prewarmed_surface` | `151` | `Surface::Primed` (not modeled); `FakePlatform.surface_warm` | 10 assignments | High (F4) |
| `media_active` | `152` | Media track + pause grace; pill predicate; Settings media helper | 8 assignments + test events | Medium (F16) |
| `close_fenced` | `153` | `share.is_active()`; `is_close_fenced` | Set by SetCloseFence + share | Low |
| `connected_displays` | `154` | UI display picker; `active_display` | DisplaysChanged | Low |
| `active_display` | `155` | `active_display_uuid_hint`; `geometry`; `display_suspended`; UI picker | `reconcile_display_selection` | Medium |
| `active_display_uuid_hint` | `156` | Fallback input only | ActiveDisplayChanged | Low |
| `display_suspended` | `157` | `active_display.is_none()` (usually) | Selection Suspended/restored; not updated by Settings | Medium (F3) |
| `fullscreen_states` | `158` | `is_active_display_fullscreen`; auto-hide predicate; UI? | FullscreenStateChanged (dedup) | Low |
| `geometry` | `159` | `active_display` + `NotchGeometry` recompute | Selection change | Low |
| 6× `pending_*` | `160-171` | UI `PendingTimer`; `has_pending_timers`; `FakePlatform.pending_timers` | arm/cancel; Seq fence | **High** (F6) |
| 6× `Seq` | `160-170` | Attempt values in UI/fake | Bumped on cancel | High (F6) |
| `gpu_released` | `173` | Surface tier; `FakePlatform.gpu_parked` | 10 assignments | High (F4) |
| `settings_open` | `176` | Native key status; `enforce_hover_wake`; `settings_hover` tests | SettingsOpened/Closed | Medium (F17) |
| `calendar` | `177` | `AppConfig.calendar_enabled`; `SettingsModel.calendar_auth`; app adapter | ConfigUpdated + auth events | Medium |
| `media` | `178` | `media_active`; Settings helper; app MEDIA_MONITOR | Events + ConfigUpdated | Medium |
| `battery` | `179` | `media_active` pill; Settings? | BatteryUpdated/timer | Low |
| `shelf` | `180` | UI reads `shelf()`; app ShelfStore | Events; `clear_thumbnails` on deep | Medium |
| `share` | `181` | `close_fenced`; UI; app AIRDROP_CONTROLLER | Share* events | Medium |
| `shelf_paste_shortcut_registered` | `183` | `hotkey.rs` token; app atomic | 10 sync calls | High (F19) |
| `machine.config` | `134` | `app_config` (3 fields); env override; UI | `update_config`/`set_config`/diff | Medium |
| `app_config` | `135` | `SettingsModel.config`; TOML; native controls; tray | 3 writers | **High** (F7) |
| `SettingsModel.config` | `settings.rs:254` | machine's app_config; controls | `sync_from_notch` on open/save | High |
| `SettingsModel.telemetry.phase` | derived | `notch_phase` | forced equal in 2 methods | Low |
| `SettingsSession` 7 fields (peak/settled/baseline/measuring/3 deadlines/seq) | `settings.rs:849-862` | `SettingsModel.telemetry` | open/close/poll | Medium |
| `live_phase` atomic | `main.rs` | machine phase | written on 4 commands, wrong on ShowOverlay | Medium (F18) |
| Native controls' values | `pages.rs` panes | `SettingsModel.config` | `update_*` on every snapshot | Medium |
| `SHELF_PASTE_SHORTCUT_REGISTERED` | app | machine bool | command sink | Medium (F19) |
| Tray checkmarks (`exclude_from_capture`, visible) | `tray.rs` | `AppConfig` | command sink | Low |
| Overlay `input`/`visible`/`parked` | `FakePlatform` / Rune | machine phase | commands | Low |

---

## 5. Performance & memory notes for this area

- **Timer wakes.** The machine's only recurring wake is `GpuRelease` (3 s) then `DeepDormant` (60 s); hover/synthetic/leave/preview are one-shot. All are Rune `tx.wake_at` (no thread). The nine-slot table in `notch_shell.rs` wakes the Rune loop at the earliest due time; each `poll_timers` pass iterates all nine slots (`1336-1360`) even when empty. At 120 Hz during a grow, that is 9 comparisons/frame — negligible, but the table is an extra wake source if a slot is stale: the loop calls `tx.wake_at(timer.due)` for every future slot each frame, which is idempotent but keeps a wake armed even when the machine has forgotten the timer (the `Attempt` will reject the fire, but the wake still runs). With `Deadlines` in the machine, `next()` returns one instant and the UI wakes once.
- **`Effects` allocation.** `Effects` is inline for ≤2 effects and heap for ≥3 (`rune-core/machine.rs:88-104`). `expand` pushes ≥6, `enter_warm` ≥7, `enter_compact` ≥7, `on_pointer_entered` can extend several times → one `Vec` per transition on the main thread. Typical reveal does 2–3 such allocations; at 120 Hz only during a transition, not per frame, so cost is small but non-zero. A typed `EffectBatch` with a fixed small array per transition would avoid it.
- **Hover traces.** `enforce_hover_wake` allocates a new `Effects` and pushes a trace for every `SetPassiveEdgeMonitor`; `HoverTrace` carries `&'static str`, so no string allocation until the app formats the line. `hover_log` is bounded (`sync_channel`, `try_send`), good.
- **Config fsync.** Every Settings edit → TOML serialize (`toml::to_string_pretty` allocates the whole document) + temp file + `sync_all` + rename on the main thread. A 12-step slider drag = 12 serializations/fsyncs. This sits inside the 12–17 ms Settings budget; a 300 ms debounce removes it from the interaction path (F24).
- **Display events.** `on_displays_changed` stores a cloned `Vec<DisplayGeometry>` (each has a `String uuid`, `Option<String> name`); `reconcile_display_selection` clones the selected geometry again into `active_display` and computes `NotchGeometry` (cheap). Only on display notifications, so fine. `DisplayGeometry` is `PartialEq` and compared field by field in `target_changed` (`929-934`), which allocates nothing.
- **`NotchMachine` size.** 38 fields including 5 `Vec`s and 5 sub-machines; `Clone` is derived (`machine.rs:132`). It is a large movable value; keeping it `Clone` is useful for a future pure `step` snapshot, but nothing in production needs the clone today.
- **`diag::log`** opens the file per line with a global mutex (`diag.rs:52-67`). Low volume today (calendar/media transitions); if a transition trace is added (F14), it must reuse the off-thread writer pattern or it becomes a main-thread syscall per event.
- **Settings sampling** is already off-main-thread in production (REG-081); the `SettingsSession` only plans. No new cost.
- **Wake trace** is a 16-sample `VecDeque`, fixed; formatting only on settle and only under `GLANCE_WAKE_TRACE`. Good, except the destination is stderr (F14).
- **Memory of the state itself:** 6 `Seq` (4 bytes each), 6 `Option<Attempt>` (8 bytes each), negligible; the cost is complexity, not bytes.

---

## 6. Testability & observability

### 6.1 What can be tested without the real OS today

- All of `machine.rs` through `NotchSession<FakePlatform>`: 55+ tests. The fake records commands and timers; tests fire timers by kind (`fire_timer`) and inspect the 20 mirrored fields.
- Display selection/geometry, config TOML round-trip and atomic save, motion spec, presentation frames, wake trace, focus session, contrast, settings model/session, hotkey backend: all pure and well covered.
- The two random walks (2,000 + 400 events) are the strongest assets in the area: they catch illegal phase/monitor/input/timer combinations. They are, in effect, a hand-written `State::check()`.

### 6.2 What cannot be tested without the real OS

- **Timer timing.** `FakePlatform::fire_timer` ignores the delay; no test can prove a 100 ms timer does not fire at 50 ms, that a late timer is rejected, or that two timers coalesce. It proves only the attempt token.
- **The production effect runner.** `raw_sink` has no test double; core tests prove the fake's semantics. `BackgroundMode` filtering is tested in `background.rs` but not against the real sink.
- **The Settings window's native callbacks and layout.** The 48 source-text guards and the live harnesses substitute for a headless AppKit. That is why the clipping bug has no unit test.
- **Settings open/close key-state transitions.** `SettingsOpened/Closed` are dispatched by the app; core tests synthesize them, but the real "lost key" path is only covered by a live protocol test (`settings_hover_protocol_live.rs`).
- **Config concurrent writers** (Settings + tray + dev build) cannot be tested today because the store has no locking/merge model.
- **A real clock / wall-clock durations**: absent from the machine entirely.

### 6.3 Observability today

- `Glance.log` receives: calendar worker (16 sites), machine calendar/media (5), notch shell calendar trace (1). Nothing for Settings, config, hover decisions, timers, phase.
- `hover.log` receives stable hover tokens (source/decision/reason) via `HoverTrace`; this is the best diagnostic in the area and the model to copy. It is off-thread and bounded (REG-153).
- `GlanceDev.log` receives Settings session lines only in `.dev`/`GLANCE_DEV_DIAG`.
- `GLANCE_WAKE_TRACE` writes one line per settled wake to **stderr**; lost in a Finder launch.
- A user report "the Settings page was clipped" leaves no trace: the build stages in `pages.rs` call `gate::trace_mark` (only in gate mode), and the native window has no "row not drawn" assertion in production.

### 6.4 What a proper diagnostic would look like

One `Glance.log` with category + monotonic timestamp, written off-thread:
```
state phase=WarmDormant->Expanded cause=PointerEntered hold=POINTER
timer arm kind=HoverEnter due=... in=100ms
timer fire kind=HoverEnter due=... late=0ms
surface Warm->Primed cause=PointerEntered
settings open tab=General build=gen_start…gen_end rows=8/9 clipped=AnimationSpeed
config apply key=hover_delay_ms 100->250 save=debounced
```
A bounded ring (last 256 state transitions) that the menu bar can copy makes a bug report self-contained. This is ~150 lines and would have answered the user's clipped-page question directly.

### 6.5 Recommended invariant checks (replace hand-written test post-conditions)

```rust
impl State {
    fn check(&self) -> Result<(), Violation> {
        // exactly the post-conditions currently copied into the random walks
        ensure!(self.surface.is_visible() == self.phase.is_visible());
        ensure!(!self.display.suspended || matches!(self.phase, Phase::Dormant) && self.deadlines.is_empty());
        ensure!(!self.dismissal.is_active() || self.input == Input::Inside);
        ensure!(self.deadlines.contains(DeepDormant) == matches!(self.phase, Phase::Dormant { .. } if self.is_idle()));
        ensure!(self.hold(RevealHolds::POINTER) == (self.input == Input::Inside));
        ensure!(self.phase.is_expanded() ==> !self.deadlines.is_empty() || self.holds.explicit());
        ...
    }
}
```

Call it in `debug_assert!(state.check().is_ok())` at the end of every `handle`. The two random-walk tests then need only the generator, not 40 lines of duplicated assertions; any new event automatically gets the full check. This is the cheapest structural improvement in the area and can be done before any refactor.

---

## 7. Target architecture for this area

### 7.1 The core reducer

```rust
// glance-core/src/machine/state.rs
pub struct State {
    phase: Phase,                 // Dormant | CompactPill(PillKind) | Expanded { tab }
    surface: Surface,             // Absent | Released | Primed | Warm | Visible
    input: Input,                 // Outside | Inside | DismissedUntilLeave
    holds: RevealHolds,           // POINTER | EXPLICIT | PREVIEW | DRAG | PASTE
    modal: Modal,                 // None | Settings { preview: bool }
    display: DisplayState,        // Available(DisplayGeometry) | Suspended
    view: View,                   // tab, drop, share, shelf summary, media summary
    deadlines: Deadlines,         // absolute Instants, one slot per TimerKind
    config: Settings,             // the single source of truth (see 7.2)
    trace: TraceState,            // bounded ring, opt-in
}

pub enum Event { /* 69 variants, but grouped: Input(..), Display(..), Activity(..), Timer(..), Command(..) */ }

pub struct Step { pub state: State, pub effects: Vec<Effect>, pub next: Option<Instant> }

pub fn step(state: State, event: Event, now: Instant) -> Step;
```

Properties:
- `step` is pure except for the config store effect (data only). `crate::diag::log` becomes `Effect::Log`, executed by the runner.
- `state.next_wake()` is the only timer truth; no `Attempt`/`Seq` is needed because the deadline value is the fence: `Event::TimerFired { kind, due }` is accepted only if `state.deadlines[kind] == Some(due)`.
- Every derived predicate (`hover_wake_allowed`, `should_show_compact_pill`, `is_fullscreen_auto_hidden`, `dimensions`, `is_close_fenced`, `is_registered`) is a method on `State`, not a stored bool.
- `State::check()` encodes the invariants from §6.5; `debug_assert` in `step` makes every test a property test.

Effect split:

```rust
pub enum Effect {
    Ui(UiEffect),          // timers handled by the host clock; blur; pixel caches
    System(SystemEffect),  // panel/display/keys/hotkey/share/calendar/media services
    Persist(Settings),
    Log { category: Category, event: &'static str, fields: Fields },
}
```

One `fn run(effect, ui: &mut Ui, sys: &mut System)` in the app. The host passes `now` and turns `step.next` into one `tx.wake_at`.

### 7.2 The settings registry

```rust
pub struct SettingDef {
    pub key: &'static str,                 // "hover_delay_ms"
    pub pane: Pane, pub section: &'static str, pub order: u16,
    pub label: &'static str, pub caption: &'static str,
    pub control: Control,                  // Toggle | Segmented(&[Variant]) | Presets(&[u64]) | Stepper { min, max, step } | DisplayPicker
    pub default: Value,
    pub validate: fn(Value) -> Result<Value, Repair>,
    pub apply: Apply,                      // Live(fn(&mut State, Value)) | OnReveal | Restart
    pub persist: bool,
}

pub const SETTINGS: &[SettingDef] = &[ ... ]; // 12 rows today
```

Generation options, in increasing order of payoff:

1. **Table + key-set test** (1 day): keep `AppConfig` hand-written; add `SETTINGS` and a test that `toml::Value` keys == `SETTINGS` keys, plus `SettingsModel::apply(key, value)` and `update_pane` loops. This alone removes the "forgot to wire" class and most of `pages.rs`.
2. **Macro-generated config** (1 week): `glance_settings! { hover_delay_ms: u64 = 100, 0..=600 step 50, … }` emits the struct, `Default`, serde, `validate`, `SETTINGS`, typed getters/setters, and `SettingsAction::ConfigChanged` on change. `AppConfig` remains the serialized shape.
3. **UI generation** (2 weeks): `glance-macos` builds each pane from `SETTINGS` (`Control` → `views::*`), one `settingChanged:` callback resolves `sender.identifier()` to an index, `update_pane` loops over the descriptors. `views::setting_row` takes the descriptor so labels are written once.

The machine's apply path becomes:

```rust
for (key, old, new) in self.config.diff(&next) {
    if let Some(effect) = SETTINGS[key].apply_effect(old, new) { effects.push(effect); }
}
self.config = next;
effects.push(Effect::Persist(self.config.clone())); // debounced by the runner
```

`selected_calendar_ids` either gets a `Control::CalendarPicker` and an `Apply::Live`, or is deleted from the schema and the TOML.

### 7.3 Before/after estimates

| Metric | Today | Target | Delta | Basis |
|---|---:|---:|---:|---|
| `machine.rs` lines | 2,609 | 1,500–1,800 | −800 to −1,100 | F1/F4/F5/F6: 6 Seq + 6 Option + 6 arm/cancel (~250), 10 booleans + 60 assignments (~200), 5 sub-state wrappers (~100), collapse helpers (~150); ESTIMATE |
| `machine.rs` fields | 38 | 24–28 | −10 to −14 | 10 bools → 3 (input, modal, surface enum) + holds/deadlines; ESTIMATE |
| Timer registries | 4 (`platform`, UI slot, UI poll, UI getter) | 1 (`Deadlines`) | −3 | F6 |
| `Seq`/`Attempt` pairs | 5 | 0 | −5 | F6 |
| `settings.rs` | 1,421 | 700–850 | −570 to −720 | 9 duplicated setters (~63), 9 wrappers (~70), 3 scheduling copies (~100), registry-generated model/presentation (~300) |
| Settings UI wiring (pages + callbacks) | ~2,000 (pages 1,104 + 11 callbacks) | ~700 | −1,300 | 16 controls × ~60–80 lines; ESTIMATE |
| `platform.rs` | 733 | 350–450 | −300 | FakePlatform mirror replaced by an effect log; seam deleted or single adapter |
| Config apply diff | ~70 lines, 10 branches | ~15 lines, 1 loop | −55 | F7 |
| Sync points per new setting | 8–10 | 1 | −7 to −9 | F8 |
| Log lines per reveal | 0 in `Glance.log` | 4–6 | +observability | F14 |
| `notch_shell` timer code | ~120 | ~15 | −105 | F6 |

Total realistic deletion: **2,300–3,000 lines** across `glance-core`, `glance-ui` and `glance-macos`, plus 6 hand-maintained enums/lists. This is a step change, not polish; it does not require touching the Rune renderer or the native Settings layout engine in the same change.

### 7.4 Migration path (shippable at every step)

**Step 0 — invariant harness (1–2 days, no behaviour change).**
Add `State::check()` (or `NotchMachine::check()`) with the ~10 post-conditions now copied into `notch_machine.rs:1040-1093` and `multimonitor_fullscreen_bridge.rs:837-902`; call it in `handle` under `debug_assert!`; add it to every test. Add the two missing tests (F2, F3). This is pure gain and makes the rest safe.

**Step 1 — own the timers (3–5 days).**
Introduce `Deadlines` inside `NotchMachine`; make `ScheduleTimer`/`CancelTimer` update it and also keep emitting the existing commands; add `tick(now) -> Effects` that fires due slots with the stored instant; make `NotchShellState::poll_timers` call `machine.tick(tx.clock())` and drive `tx.wake_at` from `machine.next_deadline()`. Delete the nine-slot table, the three matches and the `Seq` pairs. Add a `FakeClock` to `FakePlatform`. After this, timing is deterministic and the timer-leak class is structurally closed.

**Step 2 — reveal holds and surface axis (1–2 weeks).**
Replace `hovered`/`dismissed` with `holds` + `Dismissal`, and `gpu_released`/`prewarmed_surface` with `Surface`. Keep `hovered()`, `is_hovered()`, `gpu_released()`, `has_prewarmed_surface()`, `settings_open()` as derived accessors so `glance-ui` and tests compile unchanged. Fix F2/F3/F17 by construction; add `settle_phase()`. Behaviour parity is checked by the step-0 `check()`.

**Step 3 — settings registry, table first (1 week).**
Add `SETTINGS` and the key-set test. Generate `SettingsModel` setters and `pages::update_*` from it; keep the existing native callbacks as thin adapters until each pane is ported. Move `AppConfig` validation to load/save and log repairs. Delete `selected_calendar_ids` or wire it. Move the config save to a debounced background writer.

**Step 4 — one runner (1 week).**
Split `Effect::{Ui,System}`; implement one app runner; delete `raw_sink`'s free-form match and `NotchShellState`'s command intercepts as separate paths; delete `PlatformBridge`/`NotchSession` (or make production use them). Keep `FakePlatform` as a recording rig.

**Step 5 — pure reducer (optional, 1–2 weeks).**
Turn `State` into a value and `step(state, event, now) -> Step`; move the `&mut self` handlers gradually; the public API can remain `handle` until the UI is ported. This is where proptest/shrinking becomes possible.

**Risk controls:** each step is independently revertible; step 0 proves parity before any deletion; the UI accessors keep `glance-ui` compiling through steps 1–3; the native Settings window is ported pane by pane in step 3.

---

## 8. Cross-area observations

- **Settings UI (auditor 04/05):** labels and captions are written twice per control (`pages.rs:153-169`), and the same strings live again in `setting_row`; the clipped General page is a layout-list problem in `pages.rs`/`settings_window.rs`, not in `settings.rs`. A registry (§7.2) removes the duplicate labels but not the layout engine.
- **Settings UI:** `settings_window.rs:3046` copies `anchor_scroll.frame()` at build time and never re-syncs; `settings_window.rs:3466` admits the staged layout can leave the window at the content fitting height. That is the direct suspect for the user's 40% gap; the core model cannot cause it.
- **`glance-macos`:** `settings_window.rs:701-703` writes the three tab titles a third time; `views.rs:475` a fourth; `gate.rs:4966` a fifth in the QA assertion.
- **`glance-app`:** the `live_phase` atomic (`main.rs:1055-1071`) is a second phase truth and is wrong for hover-expanded Home; see F18. It should be deleted with the registry/Settings sync work.
- **`glance-ui`:** `NotchShellState` owns the timer table, `park_settle_frames`, `deferred_collapse` and `WakeTrace`; these are state-machine concerns that leaked into the renderer (`notch_shell.rs:75-121`). F6/F14 move them back.
- **`glance-ui`:** `native_compact_media_visible` (`notch_shell.rs:295-307`) recomputes a five-term predicate from machine getters; it is a fourth "should the compact thing show?" predicate beside `should_show_compact_pill`, `has_live_activity` and `is_fullscreen_auto_hidden`. The UI auditor should treat it as derived view state, not truth.
- **`glance-macos/settings_window/theme.rs`:** the palette is duplicated from `glance_core::contrast::Palette`? It reads the core palette, but `theme::palette()` converts `Rgb` → NSColor at every call; `apply_snapshot` calls it per update (`settings_window.rs:2868`). Minor allocation churn for auditor 04.
- **`glance-app/live_e2e.rs`:** `record_action` (`:130-175`) duplicates the `PlatformCommand` taxonomy in a third match; another runner to delete with F10.
- **`docs/regressions.md`:** 157 entries, 25 mention hover; 48 guards in `regression_guards.rs`, 81 `read("…")` file loads and 203 `.contains(` assertions. The ledger is doing the job a type system and 10 invariant checks should do; audit 12 (test/architecture) should own the guard-to-structural migration.
- **`glance-macos/src/tray.rs`:** keeps its own `exclude_from_capture` and visible state; it is a fourth copy of two `AppConfig` fields. Fold into the registry's apply path.

---

## 9. Open questions for the user / lead

1. **Preview over Settings:** is the notch supposed to appear above the Settings window when the user presses Preview? If yes, F2 must be fixed by dropping the preview hold on close and collapsing; if no, `on_preview` should be ignored while `settings_open`. Either way, the current stuck-open state is wrong.
2. **Live pill while Settings is open:** should a media/battery pill that starts *after* Settings opens draw over Settings (today it does, via `reconcile_live_activity` → `enter_compact_pill` → `ShowOverlay`)? The current comments only justify an already-active pill.
3. **`leave_delay_ms`:** it is persisted and applied but has no Settings control and no validation. Is it meant to be user-configurable, or should it be a constant? If the latter, delete it from `AppConfig`.
4. **`selected_calendar_ids`:** is per-calendar filtering planned? It is currently a persisted field that does nothing. Delete or implement.
5. **`deep_dormant_secs = 0`:** the Settings UI clamps to 15–300, but TOML accepts 0 and the machine treats it as "park immediately". Is 0 a supported user value (a "never keep warm" mode) or a test-only value? This decides whether validation rejects it.
6. **Config durability policy:** is it acceptable that a corrupt config is replaced by defaults with only stderr, and the old file overwritten on the next save? Should there be a `.bak` and a visible "settings were reset" notice?
7. **`hover_wake_in_fullscreen`:** product policy or test seam? If product, it needs a Settings row and persistence; if test-only, it should leave `NotchConfig`.
8. **The 100 ms hover delay:** the gate's 103.8 ms p50 is 100 ms of intentional delay. If the new architecture makes the reveal path cheaper, does the product still want 100 ms? This is the single largest latency term and is a product decision, not a code one.
9. **Effect ownership:** do you want the UI and the system commands split at the type level (`Effect::Ui`/`System`), which forces one runner, or is a single `PlatformCommand` list with one adapter enough? The former deletes the two-stage dispatch; the latter is smaller.
10. **Migration appetite:** is a 2–3k-line deletion over 4–6 weeks acceptable if the app ships at every step, or should this be scoped to step 0–1 (invariants + timers) first and re-evaluated?

---

## 10. Coverage table

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-core/src/machine.rs` | 2,609 | yes |
| `crates/glance-core/src/platform.rs` | 733 | yes |
| `crates/glance-core/src/presentation.rs` | 294 | yes |
| `crates/glance-core/src/motion.rs` | 323 | yes |
| `crates/glance-core/src/wake.rs` | 269 | yes |
| `crates/glance-core/src/focus.rs` | 242 | yes |
| `crates/glance-core/src/hotkey.rs` | 266 | yes |
| `crates/glance-core/src/display.rs` | 512 | yes |
| `crates/glance-core/src/config.rs` | 314 | yes |
| `crates/glance-core/src/settings.rs` | 1,421 | yes |
| `crates/glance-core/src/background.rs` | 157 | yes |
| `crates/glance-core/src/diag.rs` | 78 | yes |
| `crates/glance-core/src/contrast.rs` | 728 | yes |
| `crates/glance-core/src/lib.rs` | 30 | yes |
| `crates/glance-core/Cargo.toml` | 20 | yes |
| `docs/adr/0003-focus-safety.md` | 90 | yes |
| `docs/adr/0004-data-root-isolation.md` | 41 | yes |
| `crates/glance-core/tests/notch_machine.rs` | 1,311 | yes |
| `crates/glance-core/tests/hover_rearm.rs` | 515 | yes |
| `crates/glance-core/tests/regression_guards.rs` | 1,673 | yes |
| `crates/glance-core/tests/settings_session.rs` | 791 | yes |
| `crates/glance-core/tests/tray_and_config_session.rs` | 378 | yes |
| `crates/glance-core/tests/multimonitor_fullscreen_bridge.rs` | 904 | yes |
| `crates/glance-core/tests/settings.rs` | 273 | yes |
| `crates/glance-core/tests/settings_edges.rs` | 232 | yes |
| `crates/glance-core/tests/settings_effects.rs` | 77 | yes |
| `crates/glance-core/tests/settings_hover.rs` | 190 | yes |
| `crates/glance-core/tests/motion.rs` | 224 | yes |
| `crates/glance-core/tests/presentation.rs` | 321 | yes |
| `crates/glance-core/tests/wake.rs` | 112 | yes |
| `crates/glance-core/tests/display_selection.rs` | 160 | yes |
| `crates/glance-core/tests/display_geometry.rs` | 262 | yes |
| `crates/glance-core/tests/focus.rs` | 99 | yes |
| `crates/glance-core/tests/focus_evidence.rs` | 95 | yes |
| `crates/glance-core/tests/config.rs` | 292 | yes |
| `crates/glance-core/tests/config_edges.rs` | 156 | yes |
| `crates/glance-core/tests/diag_log.rs` | 34 | yes |
| `crates/glance-core/tests/contrast.rs` | 69 | yes |
| `crates/glance-core/tests/gate_mode.rs` | 161 | yes (uses `telemetry.rs`, owned by another auditor) |
| `crates/glance-core/tests/share_bridge.rs` | 532 | partial: 1-260 (share fence, collapse) |
| `crates/glance-core/tests/airdrop_drop.rs` | 376 | partial: 1-200 (queued drop ordering) |
| `crates/glance-core/tests/shelf_paste_hotkey.rs` | 347 | partial: 1-240 (collapse/release, hotkey truth) |
| `crates/glance-core/tests/drop.rs`, `drop_payload.rs`, `shelf_*`, `media_*`, `calendar_*`, `battery_bridge.rs` | — | not read line-by-line; they exercise sub-machines outside this area's line-by-line scope. The machine-facing assertions in each were found via `grep` and are cited where relevant. |

**History commands used:** `git log --format='%h %ad %s' --date=short -- crates/glance-core/src/machine.rs crates/glance-core/src/platform.rs`, `… settings.rs config.rs`, and `git show` on `42d92a0` (hover invariant), `c61039e` (Settings GPU release), `86b1e6c` (motion speed setting). Ledger counts: `grep -c '^| REG-' docs/regressions.md` = 157. Guard counts: `grep -c '^#\[test\]' regression_guards.rs` = 48; `read("` = 81; `.contains(` = 203.
