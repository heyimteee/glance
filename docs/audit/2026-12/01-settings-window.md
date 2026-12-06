# 01 — Native AppKit Settings window audit
Auditor scope: `crates/glance-macos/src/settings_window.rs` (5,834), `crates/glance-macos/src/settings_window/{views,pages,gate,ca_trace,telemetry,theme,session_log}.rs` (2,732 + 1,104 + 740 + 141 + 109 + 90 + 43), the contract it talks to (`crates/glance-core/src/settings.rs` 1,421, `crates/glance-core/src/config.rs` 314), and the Settings tests, gate script and history. Commit: `02629e6`.

Read-only audit. No repo edits, no git state changes, no builds, no ssh.

---

## 0. Executive summary

The Settings window is the most carefully *measured* code in the repo and one of the least *modelled*. 10,793 lines produce 16 controls and one custom telemetry readout. The geometry of the window is owned by three layout systems at once (manual frames, autoresizing masks, Auto Layout), the visible pane's scroll frame is **copied once** from another view and never derived again, and visibility of pane content is driven by a multi-turn hide/unhide state machine with detached threads and a global "current controller" slot. Every bug class in the history — double sidebar highlight, dead first clicks, stale scroll hairline, memory overshoot, focus rings, titlebar band — is a symptom of hand-maintained invariants across those ad-hoc mechanisms. The user's clipping bug is not an isolated miss; it is the predictable output of a design where no single place knows what the page's geometry and visibility *must* be.

**Top 10 findings**

1. **P0** — The visible pane's scroll frame is copied from `anchor_scroll.frame()` at build (`settings_window.rs:3046`) and is never re-derived from the layout guide. One line is the sole geometry source; 21 forced layouts and every resize path leave it untouched. Prime root-cause candidate for the General-page clip (F1).
2. **P0** — Pane visibility is a hide/unhide/alpha-0 state machine over *every arranged subview* (`settings_window.rs:1300-1303`, `1353-1383`, `1412-1420`, `1565-1574`). `NSStackView` detaches hidden arranged subviews, so a skipped restore shrinks the document and leaves blank space — exactly the user's "gap" shape. No test asserts arranged-subview visibility (F2).
3. **P1** — The code admits the staged build can leave the window at the content view's fitting height and re-pins the size **only on the first show** (`settings_window.rs:3466-3471`). `reopen()` never re-asserts geometry; `first_show` makes the first wrong size permanent (F3).
4. **P1** — The in-product QA/stress path is dead and will crash: `qa_stress_start` schedules `qaStressTick:` (`settings_window.rs:5793`) but the method was deleted (present at `ad822ad:655`, absent at HEAD). Any `--glance-harness=settings-soak` run aborts with an unrecognized selector (F4).
5. **P1** — Adding one setting requires 12–22 hand edits across ~8 files, including three copies of the same enum→segment map, labels written 2–4 times, a focus chain duplicated in product and in two test lists, and control ids duplicated in a real-input string array (F5, §3).
6. **P1** — Three layout systems and 21 `layoutSubtreeIfNeeded` / 14 `displayIfNeeded` calls; the 24/8/16 pt paddings, the 760 pt cap and the titlebar band exist as both constraints and constants in the audit; the pane area has two competing owners (constrained hidden placeholder vs frame-based visible scroll) (F6).
7. **P1** — ~95 mutable state slots (34 `Cell` + 36 `RefCell` type occurrences) with no invalidation story. Confirmed dead or write-only: `skip_memory_update_once`, `preview_duration`, `stress`, `stress_timer`; under-counted timers in `qa_timer_count` (F7).
8. **P1** — Test and gate code ships in the product: 740-line gate module, 109 trace marks, 51 public `qa_*` functions, 15 `GLANCE_*` branches, 44 synchronous dev-log call sites, 278 `unsafe` occurrences. The certified path differs from the shipped path in placement, window level, activation and logging (F8).
9. **P2** — Objective-C lifetime and selector assumptions: `set_class` swizzle on a live `NSTableView`, raw custom-selector sends to row/cell views, two timers not invalidated at teardown, a timer-retains-target cycle, a one-slot global telemetry response mailbox (F10).
10. **P2** — In the shipped app Settings writes **nothing** to any log. `session_log` requires a `.dev` bundle id or `GLANCE_DEV_DIAG`; the user's report is undiagnosable by construction (F11).

**Single highest-leverage change:** delete the concept of "a pane's geometry and visibility are managed by hand". Replace the three layout systems and the pre-display machine with one declarative page description rendered by one deep module whose single layout owner derives every frame from the container, plus one `geometry_and_visibility_invariants()` check called after every show/switch/resize/appearance change and by the gate. That deletes F1, F2, F3, F6 and most of F7 in one move, and it is the precondition for the maintainability goal: adding a setting becomes one row in a table.

---

## 1. Map of the area

### 1.1 Files and responsibilities

| File | Lines | Responsibility |
|---|---:|---|
| `settings_window.rs` | 5,834 | Window/controller, 41 ivars, 41 ObjC methods, staged build state machine, pre-display state machine, sidebar table delegate, geometry audit, 51 `qa_*` entry points, ~30 selectors, capture/menu QA, stress scaffolding |
| `settings_window/views.rs` | 2,732 | 13 `define_class!` subclasses (Panel, ThemedLabel, LogoView, ThemedImageView, ToggleView, FocusButtonView, FlippedView, SidebarRow, NavCell, Bar, NotchPreview, SettingsWindow, SidebarTable), theme registry, stack/constraint helpers, page document, focus ring layers, image capture |
| `settings_window/pages.rs` | 1,104 | The three panes: build (`start_general`/`finish_general`, `build_media`, `build_memory`) and update (`update_general`/`update_media`/`update_memory`); pane handle structs |
| `settings_window/gate.rs` | 740 | Measurement: 8 ms arm/reset, frame counters via `CADisplayLink`, trace marks, build-stage timings, event monitors, synthetic click, gate target class |
| `settings_window/ca_trace.rs` | 141 | `GLANCE_CA_TRACE`-gated `drawRect` counters and view/layer tree dump |
| `settings_window/telemetry.rs` | 109 | Serial telemetry worker, one global `PENDING` response slot, main-queue post |
| `settings_window/theme.rs` | 90 | Palette (mirrors `glance-ui` Monochrome Studio), fonts, QA dark override |
| `settings_window/session_log.rs` | 43 | Opt-in (`.dev` bundle or `GLANCE_DEV_DIAG`) append+flush log per line |
| `glance-core/src/settings.rs` | 1,421 | Pure model + session (11 config setters, telemetry plans, presentations) |
| `glance-core/src/config.rs` | 314 | `AppConfig` (12 fields), TOML load/save, atomic rename |

Tests: `settings_interaction_live.rs` 1,528, `settings_window_qa_live.rs` 215, `settings_hover_protocol_live.rs` 209, `settings_window_live.rs` 111; core `settings_session.rs` 791, `settings.rs` 273, `settings_edges.rs` 232, `settings_hover.rs` 190, `settings_effects.rs` 77; plus `tray_and_config_session.rs` 378. Gate: `scripts/gate-settings.sh` 255.

### 1.2 Control and data flow

```
status menu / gear / ⌘,           tray "Memory Monitor"
        │                                │
        └──────── PlatformCommand::OpenSettings{tab} ────────┐
                                                             ▼
                              glance-app main.rs:1243 open_or_focus_settings_from_overlay
                              (inside overlay.update = Rune frame)
                                 builds SettingsRequest: config, displays, auth, phase,
                                 action_sink, telemetry_sampler, light_sampler,
                                 on_close, on_focus_change, on_recheck_calendar
                                 │
                                 ▼
                    settings_window::open_or_focus (main thread)
                    ├─ reuses open window?  → reopen(request) → show()
                    ├─ build pending?       → return
                    └─ new SettingsWindowController + SettingsSession
                       schedule_main_unsend(configure_and_show)   ← next run-loop turn
                                 │
                                 ▼
        staged build: Window→Content→SidebarHeader→SidebarTable→TableRows×3→
        TableLayout→SidebarFooter→SidebarLayout→Tail→Detail→Ui→InitialPane→
        OrderFront→Present   (one stage per performSelector turn, guarded)
                                 │
                                 ├─ ensure_page(initial)  ← builds full page tree
                                 │    └─ scroll.setFrame(anchor_scroll.frame())   ★
                                 ├─ attach_page (isHidden toggles)
                                 ├─ show(): content.layout; setContentSize (first only) ★
                                 └─ prebuildNextPane: ×2 → predisplayNextPane: loop
                                        hide all arranged subviews, unhide 1 per 2 ms,
                                        alpha 0 after draw, restore at finish   ★
                                 │
   user clicks sidebar ──────────► selectionDidChange → show_pane
                                     session.select_tab (pure)
                                     attach_page (isHidden) + install_focus_chain
                                     pending_switch = index
                                     thread sleep 24 ms → postSwitchApply
                                       (unhide cards, apply snapshot for pane)
                                 │
   any control ──────────────────► ObjC selector (16 handlers)
                                     session.set_*  → SettingsModel::set_* (pure)
                                       → SettingsAction::ConfigChanged(AppConfig)
                                         → app overlay.update → PlatformEvent::ConfigUpdated
                                           → ConfigStore::save (atomic tmp+rename)
                                     refresh_after_change → apply_snapshot (ALL panes)
                                 │
   host pushes live state ───────► settings_window::sync(SettingsSync)
                                     session.model_mut().sync_from_notch(...)
                                     apply_snapshot (ALL panes)
                                 │
   Memory pane ──────────────────► session.telemetry_due(now, active) → TelemetryPlan
                                     → TelemetryQueue worker (procwatch/malloc, off main)
                                     → PENDING slot → main queue → apply_telemetry_response
                                       → only if formatted presentation changed
                                       → schedule_memory_refresh (0.2 s) → update_memory
                                 │
   close (Esc/⌘W/red/gear) ──────► windowWillClose → teardown_and_close
                                     timers (3 of 5), telemetry join, observers,
                                     session.handle_close, ui=None, clear_theme_registry,
                                     on_close (hover re-arm, malloc trim), deferred slot clear
```

Threads: everything above is main-thread except (a) the `glance-telemetry` worker, (b) a **new thread per `schedule_selector_after` call** (`settings_window.rs:1803-1826`) — used for every pre-display card tick, every pane switch's post-apply, and activation fallbacks, and (c) the one-shot activation-retry thread (`2586-2599`). The scheduled selector is delivered to `CURRENT_CONTROLLER`, not to the controller that scheduled it.

### 1.3 Where the user's symptom lives

The General page is one `NSStackView` document of seven arranged subviews: the page header, three section headers and three cards (the Media page adds notes; the Memory page adds a ledger and a footer). The cards are `Panel` (layer-filled `NSView`) wrapping a vertical stack of 44–50 pt rows. At 720×500 the page document measures **559 pt** in the certified gate log (`docs/gate-settings-noninput-final.txt:13`) inside a clip of 450×476 (pre-band build) — i.e. the Privacy & System section is *legitimately* below the fold at the default size (this is the open #86 P2). The user's bug — the Animation Speed row missing **and** a ~40 % blank gap **and** Privacy & System absent — needs content after "Deep Dormant Timeout" to stop being *drawn or clipped* while the container keeps its height. Only two mechanisms in this code can do that: a clip that ends there (F1), or arranged subviews that are hidden/detached there (F2). Both are possible; neither is asserted anywhere.

---

## 2. Findings

### 01-F1 — The visible pane's geometry is a one-time copy from another view; there is no layout authority and no invariant (P0)

**Evidence**
- READ: `build_detail` creates an empty placeholder scroll view and constrains it with Auto Layout to the content layout guide and the detail panel: top = `content_top + 8`, bottom = `content_bottom − 16`, leading/trailing = ±24 (`settings_window.rs:2382-2401`). It is never removed.
- READ: `ensure_page` creates the real pane scroll, then:
  - `scroll.setTranslatesAutoresizingMaskIntoConstraints(true)` — "adding a constrained scroll to the window forced a full constraint solve over every retained pane (~20 ms per pane install)" (`3043-3045`);
  - `scroll.setFrame(anchor_scroll.frame())` — `anchor_scroll = ui.page_scroll`, i.e. whatever pane/placeholder is current (`3040`, `3046`);
  - `scroll.setAutoresizingMask(ViewWidthSizable | ViewHeightSizable)` (`3047-3050`).
- MEASURED: `grep -n "setFrame"` over the whole area shows **exactly one** `setFrame` for a pane scroll (`3046`). No other code ever recomputes it. `windowDidResize` only calls `apply_snapshot()` + `update_scroll_edge()` (`1638-1653`); `show()` only lays out the content and re-pins the window size on first show (`3461-3471`); `reopen()` calls `attach_page`/`apply_snapshot`/`show` and nothing else (`3602-3620`).
- READ: the placeholder remains alive and constrained the whole time; `attach_page` hides every `NSScrollView` subview of `detail` except the active one (`3144-3157`). So the correct geometry continues to be computed by Auto Layout for an invisible view, while the visible view is never reconciled with it.
- MEASURED (historic, same class): a certified log shows `page_scroll = (24,16) 450×476` inside a 720×500 window while the constraint rect after the titlebar band is realised is 450×448 (`docs/gate-settings-noninput-final.txt:13`; the 28 pt difference is consistent with the titlebar band, and that log predates the band fix `6270ac8`). The pane frame and the guide's rect disagreed in a shipped build. The audit that later caught this only compares the scroll's *top edge and side padding*; a scroll that is too short still satisfies it.
- READ: `gate_frame_report` prints `ui.page_scroll.frame()` and the document frame (`4681-4717`) but never prints the placeholder/guide rect. `gate_layout_audit` (`4818-4998`) checks the **active** scroll's top gap to the band (`page_gap`, 4883-4887), its left/right padding to the detail (4888-4892), traffic lights, the first sidebar row, the title and the scrolled clip. It does **not** check the pane's bottom edge (`content_bottom − 16`), its height/width equality with the guide rect, or any inactive pane. A too-short pane passes every one of those checks (a larger top gap is allowed); a too-tall pane fails only because it overlaps the band. Partial coverage of exactly this invariant is why the post-band regression (`476` vs `448`) was caught while the user's clip was not.
- INFERRED: the titlebar is realised at order-front (`FullSizeContentView`, transparent titlebar, `contentLayoutGuide`), i.e. after `build_initial_pane` and after the initial copy. The guide therefore changes by ~28 pt around show. A frame-based subview cannot follow a constraint-only change.

**Bug class it produces:** a pane whose visible rect is offset/short/long relative to the designed content area, with no way to detect it. The user sees content missing at a hard horizontal boundary and blank canvas below (the detail panel's background is the same colour as the page). This subsumes: clipped top under the traffic lights, clipped bottom above the fold, a page that cannot be scrolled to its end, and "the section is gone" reports.

**Root design cause:** two owners for one rectangle. The layout guide owns the *intended* rect (via a hidden placeholder); the pane scroll owns its own *copied* rect. Copying is a performance hack for a 20 ms constraint solve, but it converts a declarative invariant into a hand-maintained one. It also blocks a fix for the band: the correct rect is recomputed every time, for a view nobody can see.

**Blast radius:** every pane, every open and every resize; all three tabs; all QA captures that measure a control's frame; the reach assertion in the real-input gate (it hit-tests the *clip* to decide "on screen", so a short clip silently shrinks the asserted set).

**Ranked, falsifiable hypotheses for the user's clip** (none proven; each is separable with one log line)

| # | Hypothesis | Exact code path | User sequence that triggers it | Geometry invariant that catches it |
|---|---|---|---|---|
| H1.1 | Initial pane copies the placeholder's frame **before the titlebar/guide is resolved**, then no resize ever reconciles it. Because the copy is taken pre-show, the delta can be any of {band height, fitting-height delta, zero} depending on when the stage ran. | `build_detail` 2382-2401 → `build_initial_pane` 2495-2521 → `ensure_page` 3040-3050 → `show` 3461-3471 | Cold open on General from the status menu with another app frontmost (activation/key arrives after order-front); or first open after a display change | `pane.frame == guideRect.inset(24,8,24,16)` for every built pane at show and after every layout |
| H1.2 | A pane built **after** show (`prebuildNextPane`) copies the frame of a pane that was itself resized by a transient fitting-size pass; the user then switches to it. | `prebuild_next_pane` 962-1037 → `ensure_page` 3046 | Open Settings (General), wait <1 s while panes 2 and 3 build, then click the newly built pane (Media or Memory) | same invariant + `window.contentView.frame.size` equals the designed size |
| H1.3 | A display/backing-scale change (drag to another display, lid, arrangement change) changes the guide but not the pane frame; `windowDidResize` may not fire for a scale-only change. | no `windowDidChangeScreen`/`viewDidChangeBackingProperties` handler exists; `windowDidResize` 1638-1653 only re-applies values | Keep Settings open and move it to/from the built-in notched display | `pane.frame` and `doc.width == clip.width` re-checked on screen/scale change |
| H1.4 | `reopen()` (an already-open window, e.g. the gear or the tray item again) never re-asserts the pane or content geometry, and `show()` re-pins the size only when `first_show` is false, so a size that was wrong at the first show is permanent for that window's lifetime. | `show` 3469-3471; `first_show` 579/1678/3569; `reopen` 3602-3620 (calls `attach_page`/`select_row`/`install_focus_chain`/`apply_snapshot`/`show`, no layout) | Open, then press the gear/menu Settings item again while it is open, or resize and reopen | `content.frame.size == window.contentLayoutRect.size` and the pane invariant at every `show`/`reopen` |
| H1.5 | The copied frame is *larger* than the guide (the historic 476 vs 448), so the page is shifted up under the band and the bottom of the document is unreachable; the mutation direction flips with the timing. | 3046 + 2386-2401 | Any cold open | same as H1.1 (absolute equality, not a bound) |

**Why this is the top hypothesis:** it needs no skipped callback and no race in the state machine; it is a deterministic consequence of copying a rect that is derived from a guide that changes after the copy. It also explains intermittency (the copy is taken at a stage whose timing depends on the run loop) and why the user saw it "within minutes of daily use" but not in every session.

**Target design:** no pane owns a frame. The pane scroll is constrained to the same guide anchors as the placeholder (or, better, the pane is a subview of a container that is itself constrained once). If the ~20 ms constraint solve is real, solve it **once**, before any pane is added, and add panes afterwards — do not make geometry a data copy. Assert the invariant in one place (see §7).

**Estimated effect:** deletes one of the two geometry owners, the placeholder scroll view, the "hide every scroll except the active one" scan over all detail subviews (a workaround for the placeholder), and the special-case comment block; ~80–120 lines. Migration risk: medium (the 20 ms solve must be re-measured); no visual change.

**How to verify:** add `SettingsGeometry::violations(&window, &ui)` returning `Vec<String>` for: pane frame vs guide inset, doc width vs clip width, doc height vs stack fitting height, content frame vs guide. Call it at the end of `show`, `attach_page`, `windowDidResize`, appearance changes and screen changes; log one line always (bounded), fail the gate on any violation; run it in the `settings_interaction_live` matrix (it already drives resizes and all panes). A one-line log of the four rects at open would have made the user's report diagnosable.

---

### 01-F2 — Pane visibility is a hide/unhide/alpha-0 state machine over every arranged subview; `NSStackView` detaches hidden views, so a skipped restore collapses the document (P0)

**Evidence**
- READ: `predisplay_next_pane` hides **every** subview of the page stack — header, section headers, cards, notes — not just cards (`1295-1305`), after unhiding the target scroll behind the active one (`1283`).
- READ: `predisplay_card` unhides one arranged subview per 2 ms, draws it, then sets its alpha to 0 so the compositor keeps it out until the switch (`1353-1383`).
- READ: `predisplay_finish` restores `setHidden(false)` + `setAlphaValue(1.0)` for the in-flight pane only (`1412-1420`); `postSwitchApply` restores the same for the pane that became active (`1565-1574`).
- READ: every exit skips the restore in some way: `!status.is_open()` returns with the views still hidden (`1390-1392`; the window is closing, so the views are dropped, but the invariant "hidden implies closing" is implicit), `ui` None returns (`1394-1397`), `predisplay_in_flight` None returns without touching the stack (`1398`, `1430`). The whole loop runs inside `objc_guard::guarded_void` (`1315`, `1389`), so a contained panic silently ends it, and the scheduling helper spawns a thread and invokes the **current** controller (`1803-1826`), so a tick from a closed window can land on a new one.
- MEASURED: the certified open trace contains **two `predisplay_begin` marks for the same pane ~5.4 ms apart** and an immediate `predisplay_done` for the third (`docs/gate-settings-noninput-final.txt`, `GATE trace open ... predisplay_begin@863945 ... predisplay_begin@869321 ... predisplay_begin@915760,predisplay_done@915945`). Two schedulers (`prebuild_next_pane` 1018-1035 and `layout_next_pane` 1201-1218) can both arm the loop; each rewrites `predisplay_cards` and hides the stack again.
- READ: `NSStackView` defaults to `detachesHiddenViews = true`; neither `vstack` nor `hstack` disables it (`views.rs:1833-1851`). Hiding an arranged subview removes its space; the page document's height is derived from the stack, so the document shrinks while the clip keeps its height. The result is exactly "content ends at a card boundary, blank canvas below".
- MEASURED: no test or audit checks hidden/alpha state. `collect_layout_views` and `collect_page_controls` **skip hidden views** (`4760`, `5478`), so a hidden card is invisible to the only layout audit; the interaction matrix clicks controls after `qa_scroll`, which finds them by id regardless of whether they were ever drawn.

**Bug class it produces:** a pane that is permanently partially rendered (content missing at a card boundary, blank below), a card that is transparent but occupies space, or a flash of a collapsed page on a fast switch. The user's "Animation Speed row + Privacy & System missing with a ~40 % gap" is the shape of a document that ends after the previous card.

**Root design cause:** visibility is stored in AppKit view flags and mutated by a multi-turn protocol with no owner and no completion guarantee. The state that says "this page is fully shown" does not exist; it is implied by the last writer having run. Combined with `detachesHiddenViews`, an invisible implementation detail of `NSStackView` becomes a layout input.

**Blast radius:** all panes; worst on the pane the user did not open on (the pre-displayed ones), and on General when Settings was opened on Memory/Media (tray "Memory Monitor", gear while on another tab). It also silently changes the document height that `predisplay` and switch timings were tuned against, so the perf numbers are measured on a tree whose height can differ run to run.

**Target design:** delete the pre-display machine. Panes are built once (before or just after show) and are *always* fully visible; switching is `isHidden` on the pane container only. If first-paint rasterisation needs to be staged, stage it with an explicit `RasterBudget` that (a) never hides arranged subviews, (b) draws offscreen into a layer or uses `displayIfNeeded` on visible rows only, and (c) has a completion token owned by the pane ("`ready: bool` set only by the finisher"). Add the invariant `every arranged subview of the active page: !isHidden && alpha == 1 && frame.size.height > 0`.

**Estimated effect:** deletes ~210 lines (`1222-1432`), the `predisplayed`/`predisplay_in_flight`/`predisplay_cards` state, `PANE_PREBUILDS`, the per-2 ms thread spawn, and the input monitor (`1770-1801`). First-switch latency must be re-measured; a table/visible-rows design (see §7) can meet 17 ms without any of this.

**How to verify:** add the visibility invariant to the geometry audit; add a `--settings-visibility` scenario that opens on Memory, waits 200 ms (mid-predisplay), switches to General, and asserts all General arranged subviews visible and the document height equals the audited value; delete the duplicate scheduling by construction.

---

### 01-F3 — The staged build admits it can leave the window at a fitting height, and the only size pin is gated on `first_show` (P1)

**Evidence**
- READ: comment at `3466-3468`: "The staged pane/layout work can leave the window at the content view's fitting height; pin the designed size immediately before ordering front. Only the first show does this: `reopen` must preserve a size the user chose by dragging the edge." Code: `if !self.ivars().first_show.get() { window.setContentSize(720, 500) }` (`3469-3471`).
- READ: `build_content` sets the content frame to 720×500 and the window content size to 720×500 (`1962-1999`), then Auto Layout subviews are installed and a dozen forced layout passes run (`2010`, `2101`, `2215`, `2292`, `2318-2325`, `2411-2415`). Auto Layout content can influence the window's fitting size — the exact cause of REG-072 (`720→1030`), fixed by removing a `==760` constraint. The repair is a size pin, not a layout that cannot influence the window.
- READ: `show()` runs `content.layoutSubtreeIfNeeded()` **before** `setContentSize` (`3461-3471`), so the pin is applied after a layout pass that may already have changed the content view's frame; the pane frame was copied before both.
- READ: `first_show` is set at the end of `show` (`3569`) and never cleared; `publish_status` uses it for readiness (`2971`). Nothing else re-asserts the content size, and `windowDidResize` does not correct a wrong *initial* size (it only re-applies values).

**Bug class:** "the window/content is 28–200 pt off the designed size for this open, and stays that way". It produces band/padding failures in the gate (REG-072/REG-079 lineage) and can amplify or mask F1/F2 (a short content view shortens the pane clip and hides content with no other symptom).

**Root cause:** the window's size is an output of the layout engine and an input to the pane geometry, but it is asserted once, at one moment, behind a boolean. There is no single statement "the content rect is the designed rect (or the user's rect) at all times after present".

**Target design:** the window's content size is a property of the window model, set once at creation and restored from a persisted user size; Auto Layout must never participate in the window's fitting size (all content views get explicit width/hugging and `window.contentMinSize`/`contentMaxSize`; no `==` constraints that can widen the window). Assert `content.frame.size == expected` at show and after every layout in debug/gate.

**Estimated effect:** deletes `first_show` as a geometry flag (keep only a "has been shown" for readiness or derive it), the fitting-height admission, and the size pin; ~10 lines, but removes a whole class of "window is the wrong size" bugs. Migration risk: low; measure open latency (the pin is currently inside the measured open path anyway).

**Verify:** gate target 4 already logs moves; extend it to assert the content rect equals the designed/user rect at open, after each switch, and after each resize, and to compare against `contentLayoutRect`.

---

### 01-F4 — The in-product QA/stress harness is dead and crashes; the timer invariant under-counts timers (P1)

**Evidence**
- MEASURED: `qa_stress_start` creates a repeating `NSTimer` targeting `sel!(qaStressTick:)` (`settings_window.rs:5789-5802`). `grep -rn qaStressTick` finds **no method** in the current source: the method existed at `ad822ad:655` (`fn qa_stress_tick`), and at HEAD only the `sel!` reference survived the #84 rewrite.
- MEASURED: `qa_stress_action` (`5668-5764`) is `#[allow(dead_code)]` and never called; `QaStressReport`/`QaStressState` fields are only written by `qa_stress_start`/`qa_stress_wait`; `stress`/`stress_timer` are never read elsewhere. `qa_stress_wait` will block until timeout because nothing sets `done`.
- READ: the app soak harness calls it: `crates/glance-app/src/main.rs:2667` `qa_stress_start(...)` when `--glance-harness=settings-soak` and `GLANCE_SETTINGS_SOAK_SKIP_STRESS` is unset. The timer fires 20 ms later and sends an unrecognized selector to `GlanceSettingsController` → Objective-C exception → process abort (not catchable by `catch_unwind`).
- READ: `qa_timer_count` counts only `timer` and `preview_timer` (`5271-5279`), but the controller also owns `memory_refresh_timer` (created at `3204-3219`), `preview_rekey_timer` (`2782-2791`) and `stress_timer` (`5789-5802`). The stress scenario's "never more than two one-shot timers" assertion (`settings_interaction_live.rs:1141-1144`) is therefore not measuring the real timer set.
- READ: `teardown_and_close` invalidates `timer`, `preview_timer`, `stress_timer` (`3665-3673`) but **not** `memory_refresh_timer` or `preview_rekey_timer`. Both are `NSTimer`s that retain their target, so a close with one pending delays the controller's deallocation past `LIVE_CONTROLLERS == 0` (the gate's REG-074 check) until the timer fires (0.2 s / up to ~2.9 s for the re-key timer).

**Bug class:** a harness that cannot run; a gate invariant that measures the wrong thing; a controller lifetime that depends on timer phase. The 10-minute stress certified in #79/#84 was the *test-side* loop in `settings_interaction_live.rs`, not this product code — i.e. the shipped stress driver has been untested since the redesign and would crash on first use.

**Root cause:** test tooling lives in the product module and is maintained by hand, so it rots silently. The timer set is also stored as five separate `RefCell<Option<NSTimer>>` fields instead of one owned list.

**Target design:** move all QA/stress/gate code out of `crates/glance-macos/src` into a test-support crate or a separate harness binary that links the library and reaches it through `#[cfg(test)]`-free public seams; one `Timers` struct owns a `Vec<NSTimer>` and exposes `count()`, `invalidate_all()`; teardown calls it once. A compile/test-time selector registry (enumerate `sel!` names, ask the class `respondsToSelector:`) catches the missing method in CI.

**Estimated effect:** deletes ~900 lines of `gate.rs` + ~700 lines of `qa_*`/stress from the shipped binary (subject to what the gate needs), removes 15 env branches, and makes the teardown timer set structural. Migration risk: medium for the gate scripts (they call `qa_*`), low for product.

**Verify:** a unit test that every selector the controller schedules or installs as an action exists (`class_respondsToSelector`); `qa_timer_count` replaced by `timers.count()`; the soak harness re-run.

---

### 01-F5 — One setting is 12–22 hand-maintained edits across ~8 files; three copies of the same mapping; labels and ids duplicated (P1)

**Evidence (worked example: Animation Speed, end to end)**

| # | Step | Location |
|---|---|---|
| 1 | Config field + default + serde | `glance-core/src/config.rs:98`, `:115`, `:72` |
| 2 | Config consumer (motion spec) | `config.rs:134-141`; `glance-core/src/motion.rs` (`MotionSpeed`, `MotionSpeedTier`) |
| 3 | Model setter + clamp + compare + `ConfigChanged` | `glance-core/src/settings.rs:406-419` |
| 4 | Session setter that emits the action | `settings.rs:1380-1385` |
| 5 | Presentation (label, caption, reduced) | `settings.rs:831-843` |
| 6 | ObjC action handler `motionChanged:` (segment→tier map **#1**) | `settings_window.rs:844-858` |
| 7 | Build-time tier→segment map **#2** | `pages.rs:341-345` |
| 8 | Segmented labels `["Calm","Balanced","Snappy"]` **#1** | `pages.rs:346-352` |
| 9 | Identifier `"motion-speed"` (also in real-input id list, keyboard test, stress test, pixels test) | `pages.rs:353`; `settings_window.rs:4629`; `settings_interaction_live.rs:1464-1474`, `1033-1049`, `859`, `1348` |
| 10 | Preview button + id + row + focus-chain pushes | `pages.rs:354-359`, `pages.rs:410-415` |
| 11 | Value label + host view + 8 constraints | `pages.rs:360-390` |
| 12 | Preview swatch/row/cluster wiring | `pages.rs:391-402` |
| 13 | Caption label + `setting_row_custom` title string | `pages.rs:403-415` |
| 14 | Card add + spacing | `pages.rs:416-417` |
| 15 | Update path: tier→segment map **#3**, 4 writes, enable, ink | `pages.rs:994-1008` |
| 16 | Control factory (labels again, target/action, height/width, theme registration) | `views.rs:2203-2236` |
| 17 | Preview factory (title, fonts, image, accessibility label/help) | `views.rs:2357-2384` |
| 18 | Theme re-application per control kind | `views.rs:125-151` |
| 19 | Launch-time prewarm writes the segment labels **#3** and a popup/row/scroll | `views.rs:494-510` |
| 20 | Keyboard expected-order test list (product focus order duplicated) | `settings_interaction_live.rs:1461-1478` |
| 21 | Stress pool list (another copy) | `settings_interaction_live.rs:1033-1049` |
| 22 | Matrix assertions (semantics of the mapping) | `settings_interaction_live.rs:859-868` |

A plain toggle (e.g. Show Menu Bar Icon) is 12: config field+default, model setter, session setter, handler, factory call with title+help (**two strings passed twice: to the control's accessibility label/help and to `setting_row` for the visible label/caption** — `pages.rs:445-459`), identifier, focus push, update write, keyboard test entry, stress entry, theme registration, contrast/pixels test. There is no place that knows the complete set; a missed one is a bug (the history's focus-ring ×5 and menu-bar-icon omissions are this class).

Also hand-maintained per row, not itemised above: the divider after the row (`views::rule` at `pages.rs:339` for Timing & Dormancy; `:149`, `:169`, `:444`, `:588`, `:820` elsewhere — one is easy to forget on the last row, and the card then looks different), the card grouping/spacing (`add_full` + `setCustomSpacing_afterView`), and the QA/telemetry surface (`qa_state_fingerprint` formats the whole config at `366-388`; the gate's `control_enabled`/`slider_value` are generic but only cover three control types).

**Measured sync points:** 16 identifiers; 16 handlers; 3 copies of the tier map; 2 copies of the keyboard focus order (product `focus_chain` + test list) plus a third in the stress pool; 4 places that name the real-input control ids; labels duplicated 2× per row and 3× for the motion segments; 24 `fix(settings)` commits in eight days, of which at least 6 are "a hand-maintained pair disagreed" (focus ring not visible, clicks dead, row not repainted, timer count, band, memory label).

**Root cause:** the UI has no description of a setting. The description is spread across the config schema, the model setter, the presentation function, the build function, the update function, the ObjC handler, the factory, the theme registry, the focus vector and the tests. Each is a separate interface that must be kept consistent by the author's memory.

**Target design:** one `SettingSpec` row per control consumed by one renderer (§7). The spec is the only place the id, title, caption, help, control kind, option labels, binding, enabled predicate and focus position exist. Tests iterate the same table; the keyboard/stress/inventory lists are derived, not written.

**Estimated effect:** per control 12–22 edits → 1 table row (+1 core field if new). Removes ~1,100 lines of build/update/handler glue for 16 controls (estimate), the 3 mapping copies, 4 id lists, 2 focus lists, and the label duplication. Migration risk: low if done page by page.

**Verify:** a test that every `SettingSpec.id` appears exactly once in the live view tree, every view carrying a setting has an id, the focus walk equals the spec order, and the control's type matches the spec kind. The existing `inventory` scenario already does the first half; make its expected list `PAGES.iter().map(id)` instead of a literal.

---

### 01-F6 — Three layout systems, 21 forced layout calls, and constants that exist twice (P1)

**Evidence (MEASURED by grep over the eight files):** 21 `layoutSubtreeIfNeeded`, 14 `displayIfNeeded`, 3 mechanisms:

| Mechanism | Uses | Invariant it relies on | Where it conflicts |
|---|---|---|---|
| Manual frames | content 720×500 (`1962`), sidebar 222×500 (`1966`), detail (222,0,498,500) (`1971`), sidebar hairline (`1987`), pane scrolls (`3046`), Bar/NotchPreview layers (`views.rs:1467-1481`, `1547`), `qa_resize` (`3769`) | the superview's size is known and stable when the frame is set; all siblings use the same coordinate space | the superview is resized by the window and by the fitting-size engine after the frame is set; pane frames are never recomputed |
| Autoresizing masks | sidebar height (`1970`), detail W+H (`1975-1978`), hairline minX+height (`1991-1994`), pane scrolls W+H (`3047-3050`) | the size delta since `addSubview` is distributed correctly; margins stay fixed | a constraint-driven change to the superview (guide/band) is not a "resize" to autoresizing; a copy taken pre-show freezes the pre-show margins |
| Auto Layout | sidebar stack to the content guide (`2040-2056`), table `>=120` (`2211-2214`), bar separator to the guide (`2361-2379`), placeholder scroll to guide + 24/8/16 (`2382-2401`), pane doc width == clip width (`3054-3057`), `page_document` column (`2052-2095`), every stack/row/card/control constraint (hundreds), `add_full` width == stack @750 + `<=760` (`1853-1863`), nav cell, chip, tiles, buttons | the constraint set is satisfiable, the doc width is known, hidden arranged subviews are not part of the solve | hidden arranged subviews *are* detached (so the doc height changes with visibility); the doc width is only known after the clip is laid out; the priority-250 `==doc.width` + priority-750 `==stack.width` + `<=760` can be ambiguous at the cap |

Forced layout calls exist because each first solve was measured as a 9–124 ms main-thread block (comments at `2007-2009`, `2098-2100`, `2407-2409`, `3458-3460`). They are load-bearing performance interventions, not hygiene: `content.layoutSubtreeIfNeeded()` before populating the sidebar (`2010`), per-row realisation one per turn (`2175-2178`), sidebar children in two halves (`2291-2325`), detail/content after install (`2411-2415`), initial pane (`2508-2513`), a per-card layout loop (`1143`, `1162`, `1167`), show (`3463`), QA paths (`4600`, `4833`, `5560`, `5611`).

**Constants duplicated outside the constraint:** 24 pt page padding appears as constraints `2396`/`2400` and audit thresholds `4888-4891`; 8 pt top gap `2388` and `4972`; 16 pt bottom `2392` and (implicitly) the doc height; the 760 pt cap `2083`/`1861` and the page width; the titlebar band is deliberately derived from `contentLayoutRect` (`4043-4056`) but the *pane frame* is not.

**Bug class:** any change to one mechanism is invisible to the others; the audit encodes its own copy of the design constants, so an audit pass does not prove the product matches the design — only that the product matches the audit's constants. The pane's height/bottom and every inactive pane have no audit at all.

**Target design:** one layout system — Auto Layout inside a single scroll view per page, with the page container constrained once to the content guide; no frames, no autoresizing, no per-card forced layout. Performance comes from fewer views (rows) and from building before show, not from raw frames. If a constraint solve is too slow, measure and split the *tree*, not the ownership.

**Estimated effect:** removes ~40 frame/mask assignments, ~15 of the 21 forced layout calls (keep the gate's), the placeholder scroll, and the double bookkeeping of constants; ~200 lines. Migration risk: medium; must re-measure the 20 ms pane-install solve and the 9–29 ms first layout that the frames were introduced to avoid.

**Verify:** a debug assertion that no view under the window has `translatesAutoresizingMaskIntoConstraints == true` except the content view, and a gate timing check that the single layout pass is inside budget.

---

### 01-F7 — ~95 mutable state slots, several dead or write-only, no invalidation story (P1)

Full inventory in §4. The load-bearing examples:

- `skip_memory_update_once` is read once in `apply_snapshot` (`2884`) and **never written true** anywhere — dead branch.
- `preview_duration` is written (`2754`) and never read; `qa_preview_state` returns `1.0`/`0.0` instead of progress (`5282-5288`).
- `stress`/`stress_timer` (F4) are write-only.
- `predisplayed[3]`, `pane_laid_out[3]`, `pane_cards_laid_out[3]`, `pane_layout`, `pane_layout_scheduled`, `predisplay_in_flight`, `pane` form a **six-variable protocol** for "which pane is visible and how ready is it". There is no single `PaneState` enum, so every consumer re-implements the readiness test (e.g. `1234-1239`, `1553-1561`, `3249-3256`) and they disagree at the edges (F2).
- `first_show` doubles as geometry gate (F3), readiness (`2971`), and "the initial pane is predisplayed" marker (`3528-3536`).
- `pending_switch` is a `Cell<usize>` with a sentinel `usize::MAX`; a stale `postSwitchApply` on a new window is saved only by `index > 2` (`1550`).
- `observer_count` is a hand-set `2`/`0` (`2488`, `3680`), not derived from the registrations; it exists only to satisfy the QA assertion.
- Session state is duplicated between `SettingsSession` (timers, baseline, peak, settled) and the controller (`last_memory_presentation`, `last_memory_prewarm`, `park_before`, `park_feedback_until`, `skip_memory_update_once`, `telemetry_seq`, `telemetry_in_flight`).

**Bug class:** stale state, double-apply, missed clear, and invariants that pass because the counter is maintained by hand. REG-078 ("pane_layout_scheduled stuck") is literally this.

**Target design:** one `PaneState` per pane (`Unbuilt → Built → LaidOut → Ready`), one `WindowState` (`Idle → Building → Visible → Closing`), one `Timers` owner, one `TelemetryState` in the session. Delete boolean pairs. Derive counters (`observers`, timers) from the owned collections.

**Estimated effect:** ~95 slots → ~10 (estimate), removes ~150 lines of guards/sentinels. Migration risk: low if the enum replaces fields one at a time.

**Verify:** make illegal states unrepresentable in Rust (enum), then the existing lifecycle/stress assertions become structural.

---

### 01-F8 — Test and gate machinery ships in the product and the certified path is not the shipped path (P1)

**Evidence**
- MEASURED: 15 distinct `GLANCE_*` vars in the eight files: `GLANCE_BACKGROUND`, `GLANCE_CA_TRACE`, `GLANCE_COLD_DEBUG`, `GLANCE_DEV_DIAG`, `GLANCE_GATE_MODE`, `GLANCE_LIVE_E2E`, `GLANCE_NO_PANE_PREBUILD`, `GLANCE_RELEASE_GATE`, `GLANCE_SETTINGS_ABOVE_DISCORD`, `GLANCE_SETTINGS_ACTIVATION_DEBUG`, `GLANCE_SETTINGS_ORIGIN`, `GLANCE_SETTINGS_QA_DIR`, `GLANCE_SETTINGS_SHELL`, `GLANCE_SETTINGS_SOAK_ONLY`, `GLANCE_VHIDDEN`; plus 3 `--gate-shell=`, `--ca-trace`, `--glance-harness=` argument checks.
- MEASURED: 125 `gate::` references, 109 `trace_mark` calls, 51 `pub fn qa_*`, 11 `qa_*` controller methods, 740 gate lines + 141 CA-trace lines. Production `cargo` build includes all of it.
- READ: the gate and real-input harness run a `.dev`/`.dev.gate` bundle (`scripts/gate-settings.sh:168-186`, `204-208`). `session_log::enabled()` is true for any bundle id containing `.dev` (`session_log.rs:12-17`), so every certified interaction performs dozens of synchronous open+write+flush appends on the main thread (from 44 call sites) that the production bundle does not. The timing numbers are therefore measured with *extra* main-thread I/O (conservative), but the *behaviour* of the log path is never exercised in the product configuration.
- READ: the app's harness init calls `qa_set_bottom_left(true)` for `--glance-harness=gate-settings|settings-soak|cold-open|release-gate|close-memory` (`crates/glance-app/src/main.rs:2422-2435`), so the gate's window is placed at the screen's bottom-left by a QA switch; a product open computes a centred/remembered origin (`initial_settings_origin`, `256-296`). `qa_harness_enabled()` is true for any `--glance-harness=`, which also unlocks the `GLANCE_SETTINGS_ORIGIN` override (`258-268`). The gate may additionally set `GLANCE_SETTINGS_ABOVE_DISCORD`, which changes the window level to floating+1 (`329-337`, `4082-4092`); product uses floating-while-key only. So the certified window is not the shipped window in placement, level, activation and logging.
- READ: `settings_interaction_live` opens with `focused=false` at (-10 000,-10 000) (`open_with_auth` 546-558), i.e. never the non-activating-panel key path, never `makeKeyDeferred`, never `previewRekey` (it uses `qa_focus`/`click` on an unfocused window). Those are exactly the paths with the most `fix(settings)` commits (activation ×6, focus rings ×5, first clicks).
- MEASURED: `scripts/gate-settings.sh` never runs `settings_interaction_live.rs` (grep over `scripts/`, `.github`), and no script references `--glance-harness=settings-soak`; the interaction matrix is manual.

**Bug class:** a green gate that does not correspond to the shipped configuration; harness-only crashes (F4); product-only bugs (no Settings log, F11); regressions that only appear in the focused path.

**Root cause:** no seam between "the product" and "the harness". The harness reaches into product code via ~51 public functions instead of driving an interface; the product branches on the harness's environment.

**Target design:** the product exposes one narrow interface (`open(SettingsRequest)`, `sync`, `close`, `status`); the harness drives it from a separate test crate/binary. Environment-dependent placement/level/activation is passed as data in `SettingsRequest` (e.g. `placement: Placement`, `level: Level`), not read from the environment inside the module. The only product env var allowed is `GLANCE_DEV_DIAG` (or none: use the bundle id). Trace marks become `os_signpost` behind a `cfg(feature = "trace")` build.

**Estimated effect:** −~1,000 lines from the shipped module; the gate keeps its checks in a harness crate; the shipped path becomes the tested path. Migration risk: medium (gate scripts change), but it is the prerequisite for trusting any certification.

**Verify:** a source guard that `crates/glance-macos/src/settings_window*` contains no `GLANCE_*`, no `qa_`, no `gate::`; the gate builds the harness crate against the same library and asserts the same numbers.

---

### 01-F9 — Performance hacks: what they buy, what they cost, and whether a correct design can meet the ceilings (P2)

| Hack | Introduced / evidence | Buys | Cost | Still needed? |
|---|---|---|---|---|
| Staged build (15 stages, one selector per turn) | `cd242a0`, REG-070 | avoids 94–106 ms inside a Rune frame; keeps each stage ≤4 ms (measured max 23.5 ms initial_pane, 7.0 ms pane_build) | 15-stage state machine, cancellation checks in every stage, `BuildState` with 11 `Option`s, half-built-window teardown | Partly: the Rune-frame constraint is real, but one `build()` on the next run-loop turn with internal chunking (or a table that builds rows lazily) would be simpler |
| Retained hidden panes (`isHidden` switch) | `2710cab`, REG-071 | removes `setDocumentView` + full-tree layout (15–138 ms) | 3 documents in memory; geometry must be copied (F1); visibility protocol (F2) | Yes, retaining is right; hiding *arranged subviews* is not |
| `scroll.setFrame(anchor.frame())` | `d0aafbc` | avoids ~20 ms/pane constraint solve | the copy *is* F1 | No — solve once, or constrain |
| Per-card pre-display, alpha 0 | `a709d32`, `21cc51b` | Media first switch 12–17 ms / ≤1 drop; Memory 2–7 ms | +2.5 MB settled memory when all cards are pre-drawn (`1371-1373`); complex state; F2 | No, if first paint is bounded by visible rows (table/collection) instead of pre-rasterising hidden ones |
| `PREDISPLAY_CARDS = 4`, `PREDISPLAY_MEMORY_CARDS = 6` | `const` 65-66, commit `21cc51b` | caps memory | first switch of a long page may still draw below the fold | the magic numbers are a symptom of not bounding paint by viewport |
| Layer-only panels (`wantsUpdateLayer`, no `setWantsLayer`) | `ec65d6b`, REG-073 | removes CA's accelerated-CG Metal pool (~48–50 MB); graphics 0.00 MB | none significant; `drawRect` remains for text/toggle/focus | **Yes** — this is a genuine architectural win; keep |
| `wantsLayer(false)` on scroll/clip | `ec65d6b` | avoids window backings | text draws through the normal path | Yes |
| One row/card per run-loop turn | `cf6cba8`, `cd242a0` | avoids 30 ms table realization, 37–39 ms window flush | 3 extra turns | Only for the table; a table's own row realisation is the right seam |
| Custom scroll-edge notification deferral | REG-061 | avoids RefCell re-entrancy crash | a pending flag + selector | Yes (but the fix is "don't borrow across AppKit", which a one-owner state model gives for free) |
| 5 s telemetry heartbeat + presentation compare | `d0aafbc`, REG-075 | 0.02–0.18 % idle CPU | memory readout up to 5 s stale | Yes; correct |
| Serial telemetry worker + one-slot mailbox | `cd242a0`, REG-081 | procwatch off main (184–340 µs walks) | one global `PENDING`, lossy; stale `seq` never checked | Keep the worker; replace the mailbox with a channel/`Arc` slot per window |
| Background thread per `schedule_selector_after` | `a815876` | avoids 1 ms gate-timer coalescing looking like a 20 ms block | unbounded thread spawn on a 2 ms cadence; selector delivered to the *current* controller (cross-window) | No; use one `DispatchSourceTimer`/run-loop timer in common modes, or `performSelector:afterDelay:` with a tolerance and fix the measurement |
| Prewarm text/logo/header/row/scroll at launch | `ce7b1db`, `views.rs:436-510` | removes CoreText/CoreUI first-use cost from open | builds and drops a header/row/scroll and 21 text fields 2 s after launch; registry cleanup special case | Partly; a declarative row factory could prewarm once and be reused |
| `GLANCE_SETTINGS_SHELL` pre-created shell | `#84 target 3`, `4112-4150` | experiments with removing the window creation from open | dead experiment in product code (only env/arg reachable) | No; delete or move to harness |
| `content.layoutSubtreeIfNeeded()` before populating | `2007-2010` | avoids 29 ms first sidebar solve | obscure ordering requirement | No if one layout pass is allowed at the right time |

**Do the approved ceilings require the fragile hacks?** The ceilings are: Settings media first switch ≤17 ms / ≤1 drop, Preview ≤18 ms / ≤3 drops, Settings memory 28 MB open / 24.4 MB closed / 0 MB graphics. The dominant cost of a first switch is rasterising the newly visible text/layers in one CA commit (measured 10–17 ms; handler 0–2 ms, `main_block_ms=0` — `docs/settings-redesign-status.md`, "Memory first-switch attribution"). That cost is proportional to *how much newly visible content is drawn*, i.e. to the number of visible rows, not to whether the pane was built earlier. A design whose page draws only the visible ~8 rows (a view-based `NSTableView`/`NSCollectionView` with reusable rows, the way System Settings does it) bounds that cost structurally at roughly today's 4 pre-displayed cards, without hidden pages, alpha tricks or frame copies. So: **yes, the ceilings are reachable correct-by-construction**; the current design pays for them with F1/F2. The graphics-0 ceiling *requires* the layer-only panel technique — that one is not a hack, it is the design.

**Bug class it produces:** every perf fix is a new invariant to maintain; the fragile ones (frame copy, hidden pre-display, thread-per-tick) are exactly the ones that produced the user-visible bugs, while the architectural ones (layer-only panels, retained panes) are stable.

**Root design cause:** the ceilings were met by adding mechanisms at the edges (pre-display, frame copy, staged turns) instead of shaping the view tree so first paint is cheap by construction (bounded rows, one scroll, one layout).

**Blast radius:** the whole module; each hack's invariant is only understood by the person who added it (the comments are the only spec), and the gate measures the *numbers*, not the invariants, so a hack can silently stop working in a path the gate does not visit (focus path, display change, reopen).

**Verify:** for each retained hack, state its invariant and add the invariant check (F1/F2); for each deleted hack, re-measure the ceiling it served (switch/preview/memory) in the same gate run.

---

### 01-F10 — ObjC lifetime and selector safety (P2)

**Evidence**
- `AnyObject::set_class(&table, views::SidebarTable::class())` on a live `NSTableView` (`2111-2115`). The comment justifies it with "no extra ivars"; that is necessary but not sufficient (AppKit may cache isa-derived class state; the superclass chain is the same, but this is UB-adjacent). It exists to override `keyDown:`/`insertTab:`. A delegate `doCommandBySelector:` or constructing the subclass directly removes it.
- Custom-selector sends without `respondsToSelector:`: `setSelected:` to a table cell (`3346`), `setHovered:` to a row view (`3367`), `isHovered` (`4532`). They are safe only because the delegate always returns our classes; if AppKit ever reuses a row view after a class change, this aborts the process (ObjC exceptions are not catchable by `catch_unwind`).
- `Retained::retain(self as *const Self as *mut Self)` manual +1 in `build_ui` for the restyle hook (`2484-2486`) and in teardown (`3660-3664`). The hook is released only in `views::clear_theme_registry()` (`3705`); a panic between `ui = None` and that call (or a second window installing a hook) leaks the controller/session. This is the REG-074 class with a narrower window.
- Timers retain their target: `timer` (2984-2993), `preview_timer` (2795-2804), `preview_rekey_timer` (2782-2791), `memory_refresh_timer` (3209-3218), `stress_timer` (5789-5802). Teardown invalidates only the first, second and fifth (F4).
- The pre-display input monitor (`1770-1801`) and the gate's mouse/key monitors (`gate.rs:225-316`) add local `NSEvent` monitors with `RcBlock`s; the token is stored in a thread-local and removed in teardown. If a second window opens before the first's remove (not possible today, one window), the block would leak.
- `content_layout_anchors` returns retained ObjC anchors through raw `msg_send` (`4043-4056`); objc2 has typed anchor accessors for `NSLayoutGuide` — this bypass is unnecessary and bypasses the type checker.
- `telemetry::PENDING` is a process-global single slot (`telemetry.rs:27`, `95-108`); `Response::Full` carries `seq` but `apply_full_sample` never compares it (`settings.rs:1268-1280`), so a late/duplicate sample is applied as current. `telemetry_in_flight` is set false as soon as the main queue applies, while another post may already be queued — the slot can drop a response silently.
- Delegate weak references: `table.setDataSource/setDelegate` (`2137-2141`) are not cleared at teardown; the window is ordered out and `ui` dropped, so the table dies with the window while the controller is retained by `keep_alive` during the close — currently safe by ordering, fragile.
- Panic containment is real and correct: `panic = "unwind"` (`Cargo.toml:62`), 94 `#[unsafe(method` entry points, 89 `objc_guard` uses. But containment means a panicking display/layout method is *swallowed* and rendering silently stops for that view — one more way to get a half-drawn page with no crash and no log in product (F11).

**Bug class:** crashes from unrecognized selectors (F4 already proves one), use-after-free if a monitor/timer outlives the controller, leaks if a registry is not cleared, silently swallowed layout panics producing visual gaps.

**Root design cause:** ownership is expressed as a pile of `Option<Retained<...>>` fields and manual +1 retains, so every lifetime rule is a convention. The module has no `Drop`-owned timer/observer set and no rule "never send a selector to a view you did not create".

**Blast radius:** the window lifecycle (close/reopen), the telemetry worker, the theme registry and every custom view class; a single missed invalidation surfaces as a crash or a leak far from its cause.

**Target design:** one owner for timers/observers (`Timers`, `Observers`) with `Drop`; no manual `Retained::retain` (store `Weak` or use `Rc`-like ownership); typed objc2 APIs where they exist; subclass NSTableView from the start; one telemetry channel per window with a generation id checked on apply; `respondsToSelector:` before every dynamic send (or, better, no dynamic sends to views at all).

**Estimated effect:** deletes ~20 raw `msg_send`s and ~40 lines of manual lifetime code; removes 2 hazard classes. Migration risk: low.

**Verify:** a selector-registry test; a close-under-load test that asserts `LIVE_CONTROLLERS == 0` and `live_telemetry_workers() == 0` *immediately* after teardown (not after a sleep), with each timer type armed at close.

---

### 01-F11 — Observability: the shipped Settings window logs nothing; a report like the user's cannot be diagnosed (P2)

**Evidence**
- READ: `session_log::enabled()` is true only for `GLANCE_DEV_DIAG` or a bundle id containing `.dev` (`session_log.rs:12-17`). The production bundle (`com.heyimteee.glance`) writes no Settings line. `Glance.log` (the app's own log) has no Settings events at all — matches the user's "nothing in Glance.log records Settings".
- READ: everything useful is behind the gate: `gate_frame_report` (`4681-4717`), `gate_layout_audit` (`4818-4998`), `trace_mark` (no-op unless `gate::armed()`), `ca_trace::report` (`GLANCE_CA_TRACE`). The 44 `session_log::log` calls cover request/open/build/switch/close but not geometry invariants, hidden state, alpha, or per-pane readiness.
- READ: the crash/panic path prints to `eprintln!` (`objc_guard.rs:36`) and increments an atomic; in a Finder-launched app `stderr` is not captured.

**What a diagnosable report needs (minimum):** one line per lifecycle event (request, build stage + µs, show, switch, resize, appearance, close) with: window frame/content frame/contentLayoutRect; each pane's scroll frame, clip bounds, document frame, stack fitting height, visible/hidden arranged-subview counts, alpha≠1 count, `pane_laid_out`/`predisplayed`/`pane`; backing scale, screen id, appearance; the invariant verdict (`ok`/list of violations); and the same line on every invariant failure. A ring buffer of the last N events dumped to `Glance.log` on close if any violation occurred, and always on a contained panic. That is ~60 lines in the target design and would have turned the user's report into a root cause in one run.

**Bug class:** every field bug is reported as a symptom with no evidence; each investigation re-derives the state machine from source.

**Root design cause:** diagnostics are treated as a test-only concern (gate + `.dev` log), so the shipped binary has no observation point at the exact seam where the user sees the bug. The gate's trace is per-process and unstructured; there is no always-on ring or invariant verdict.

**Blast radius:** every future Settings report, including the current one; the lead cannot tell whether the user's window was 720×500, whether the page was scrollable, or which card ended.

**Target design:** `SettingsTrace` (bounded ring, always on, structured key=value) + `SettingsTrace::dump_if_anomalous()` on close/panic; `os_signpost` for latency (off by default); the gate reads the same trace.

**Estimated effect:** replaces 44 ad-hoc log calls and the gate's ad-hoc frame report; ~150 lines, no env vars.

**Verify:** reproduce a deliberately broken pane (hide a card) and confirm the trace names it; the user's next report carries the trace.

---

### 01-F12 — Focus, accessibility and the keyboard model are hand-built and split across three mechanisms (P2)

**Evidence**
- READ: focus rings are custom `CAShapeLayer`s on two button subclasses (`views.rs:644-679`, `ToggleIvars.ring`, `FocusButtonIvars.ring`), driven by `becomeFirstResponder`/`resignFirstResponder` **and** by the window's `makeFirstResponder:` override calling an invented `setGlanceFocusVisible:` selector (`views.rs:1621-1670`). The comments admit AppKit may skip the control's own transition, so there are two sources for one ring (5 `fix(settings)` commits on rings).
- READ: the key loop is a `Vec<Retained<NSView>>` per pane (`Ui.focus_chains`), installed by `install_focus_chain` (`3372-3392`) and re-installed on every switch. It is built by hand in `pages.rs` (`146-148`, `166-168`, `190-192`, `251`, `336-338`, `356-359`, `441-443`, `460-462`, `635-648`, `918-921`) and duplicated as literal lists in the keyboard test (`settings_interaction_live.rs:1461-1478`) and the stress pool (`1033-1049`).
- READ: `SidebarTable` overrides `keyDown:` for Tab (`views.rs:1765-1806`) and `insertTab:`/`insertBacktab:` (`1745-1761`), i.e. it re-implements AppKit's key-view loop because the table would otherwise consume Tab.
- READ: accessibility is ad hoc: toggles get `setAccessibilityLabel`/`Help` through raw `msg_send` (`views.rs:858-863`); the preview/primary buttons get labels/help (`2340-2346`, `2374-2379`); segmented controls, popups, sliders and the slider's value have **no** accessibility label or value description; the custom `Bar`/`Chip`/`NotchPreview` are invisible to VoiceOver; the focus-ring layer has no accessibility role. The settings row title/caption are visual labels, not accessibility labels for the control.
- READ: Full Keyboard Access is an external system setting; push buttons only become focusable with it on (issue #86 notes the harness cannot exercise it), so the focus chain's length and order differ between users.

**Bug class:** focus ring wrong/invisible/stale; Tab order diverging from visual order; VoiceOver reading "button" with no name; the same failure fixed repeatedly in one of the three mechanisms.

**Root design cause:** focus and accessibility are not properties of the setting description, so each control class re-implements them; the window, the control and the table each own a piece of "who is focused".

**Blast radius:** keyboard-only and VoiceOver users; the five focus-ring commits and REG-068 are the history; any new control can ship without a11y or focus support and no test fails.

**Target design:** the spec table carries `title`, `detail`, `help`; the renderer sets `setAccessibilityLabel/Help/Value` from the spec and gives every row an accessibility group; the focus order is the spec order (derived, not stored); focus rings are drawn by the control's own `focusRingType`/`drawFocusRingMask` (or one `FocusRing` helper applied uniformly), not by a per-class layer protocol; do not override the table's Tab handling — let the key loop do it.

**Estimated effect:** removes ~250 lines of focus-ring/layer and key-loop code and 2 duplicate lists; makes accessibility complete by construction. Migration risk: low-medium (visual verification).

**Verify:** `qa_walk_key_loop` equality with `PAGES` order for every pane; a VoiceOver/accessibility audit that every focusable control has a non-empty label and value; the existing contrast/pixels tests unchanged.

---

### 01-F13 — Dead code, stale constants and misleading comments (P3)

- `PREDISPLAY_CARDS` comment claims "lower cards are unhidden after the pre-display scroll is hidden" (`63-64`); today `predisplay_finish` unhides *all* cards (`1416-1419`), and the cap only limits the *draw* loop.
- `views.rs:505-508` prewarms a scroll at 450×476 — the pre-band geometry, now wrong by 28 pt; harmless because it is dropped, but it encodes a stale constant.
- `pages.rs:1098-1104` `let _ = BUDGET_LEDGER_LABELS; let _ = V1MemoryCeilings::DEEP_DORMANT_MB; let _ = pane.refresh; ...` — five no-ops to silence unused warnings.
- `settings_window.rs:5023` the `qa_apply_snapshot` doc sits on `qa_ca_report`; `5061-5064` three doc comments stacked before `qa_schedule_main`, two of them describing other functions; `5101-5103` two doc comments stacked before `qa_cold_preview_probe`, one of them describing `qa_cold_click_probe` (which has none, `5140`).
- `QaStatus`/`qa_status`/`qa_cold_state` overlap; `current_mb` dead (`5823-5828`); `qa_scroll_control_into_view`/`qa_perform_click`/`qa_hit_test_control` are QA-only.
- `settings_window.rs:3487-3488` duplicate SAFETY comment.

**Bug class:** a reader (human or agent) is actively misled about behaviour; a stale constant silently seeds a future copy.

**Root design cause:** comments and doc comments are not checked by anything; the code has been rewritten faster than its prose.

**Blast radius:** onboarding and every refactor that trusts a comment; no runtime effect.

**Effect:** ~100 lines; no behaviour. Fold into F4/F8's deletion.

---

### 01-F14 — `sync()` and `apply_snapshot()` re-apply every pane on every host push and every resize (P2)

**Evidence**
- READ: `sync` (`3622-3634`) is called from `main.rs:1156` on every config/state push (config change, phase change, display change, calendar change, media helper change) and calls `apply_snapshot`, which writes **all** built panes (`2857-2894`: general popup/toggle/segmented/slider/labels, media chips/toggle/CTA, memory cockpit/ledger), then drop.
- READ: `windowDidResize` (`1638-1653`) calls `apply_snapshot` on every resize tick; `appearance_restyle` (`2949-2956`) calls it after restyling every registered label/image/control (theme registry across all panes, `views.rs:80-96`).
- READ: the write path is only saved from being O(views) by per-label equality checks (`ThemedLabel::set_text` `views.rs:385-395`, `set_state_value` still calls `setState` unconditionally, `popup.selectItemAtIndex` unconditionally, `setSelectedSegment` unconditionally). A phase change (hover/expand) pushes a new `SettingsSync` and re-writes ~30 labels/controls across 3 panes on the main thread, even though only the sidebar phase label changed.
- READ: `apply_snapshot_for_pane` exists (`2898-2947`) and is the right shape, but is only used from `postSwitchApply`.

**Bug class:** idle CPU and switch jitter proportional to total view count, not visible change; a hidden pane's label edit can invalidate its stack and (in combination with F2) change the document height while hidden.

**Root design cause:** one `sync` entry point for four different kinds of change, and no per-pane dirty tracking; the session's `revision` exists but the view layer ignores it.

**Blast radius:** every host push (hover/expand/phase/config) while Settings is open; the Memory pane's own timer is the only path that dedupes at the presentation level.

**Target design:** one `apply(&Page, &SettingsModel)` per pane, called only for the active pane, plus a per-pane dirty flag derived from a revision diff (`SettingsModel::revision` exists and is unused by the UI — grep shows no consumer). `sync` computes the revision delta and applies only changed sections; the sidebar phase label is its own small binding.

**Estimated effect:** ~80 % fewer control writes per host push/resize; removes the `last_memory_presentation` special case (the presentation diff can be per-pane). Migration risk: low.

**Verify:** count `setStringValue`/`setState` calls per `sync` in a harness (instrument `ThemedLabel::set_text`); assert only the changed pane is touched.

---

## 3. Hand-maintained invariants inventory

### 3.1 The per-control table (the "add one setting" cost)

Worked example end to end: **Animation Speed** (a segmented control with a value label, a caption and a Preview button). "Menu-bar icon" shown for contrast.

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| Config schema ↔ default ↔ serde key | `config.rs:72,98,115`; TOML on disk | field missing/default drift/migration | one `ConfigField` enum with `get`/`set`/`default`/`key`, generated tests round-trip every field |
| Config ↔ model setter ↔ clamp | `config.rs:98`; `settings.rs:406-419`; `motion.rs` clamp | out-of-range values, no `ConfigChanged` | `SettingsModel::apply(ConfigField, Value)` with one clamp table |
| Model ↔ session setter ↔ action emit | `settings.rs:1380-1385` | change not persisted / not applied live | same `apply` emits exactly once |
| Session ↔ ObjC handler | `settings_window.rs:844-858`; `views.rs:2230-2232` | control does nothing | handler generated from the spec (`on_change(id)`) |
| Segment index ↔ tier enum (×3) | `settings_window.rs:847-851`; `pages.rs:341-345`; `pages.rs:994-998` | wrong segment selected / wrong tier set | `ControlSpec::Segmented { options: &[(label, Value)] }`; index is the option index, one table |
| Option labels (×3) | `pages.rs:348`; `views.rs:496-498`; accessibility (implicit) | divergent UI/prewarm/VoiceOver | labels live in the spec |
| Row title/caption strings (×2) | `pages.rs:412` + `pages.rs:413` (caption from presentation) | label differs from help/caption | spec `title`/`detail`; row factory sets both and a11y |
| Control identifier | `pages.rs:353`; `settings_window.rs:4629` (real-input ids); `settings_interaction_live.rs:1464,859,1348`; `gate-settings.sh` (implicit) | harness cannot find control / clicks the wrong one | id = spec id; harness iterates `PAGES` |
| Focus chain position (×3) | `pages.rs:356-359`; `settings_interaction_live.rs:1464-1474`; `:1033-1049` | Tab skips/loops wrong | derived from spec order |
| Update writes | `pages.rs:999-1008` | stale UI after external change | generic applier from the binding |
| Enabled predicate | `pages.rs:1000,1007` (reduced motion) | control enabled when it must not be | spec `enabled: fn(&SettingsModel)->bool` |
| Theme registration | `views.rs:2234` (`register_control`), `views.rs:125-151` | wrong colour in light/dark after change | row factory registers; one theme application per spec kind |
| Accessibility label/help | `views.rs:861-862`, `2374-2379`, `2405-2409`; absent for segmented/popup/slider | VoiceOver reads nothing | spec strings → one `apply_accessibility` |
| Tests: matrix/keyboard/stress/pixels/inventory | `settings_interaction_live.rs:824-944`, `1459-1498`, `1028-1200`, `1295-1398`, `778-822` | new control untested / list out of date | tests iterate `PAGES` |
| Contrast pairing (light/dark, focus) | `glance-core/src/contrast.rs` palette ×125 pairings; `theme.rs` mirrors `glance-ui` | unreadable text | palette tokens shared, contrast test iterates token pairs; spec uses tokens only |
| Persistence consumer | `main.rs` action sink → `PlatformEvent::ConfigUpdated` → `ConfigStore::save` | not saved / saved twice | one action, one save site |
| Telemetry/QA fingerprint | `qa_state_fingerprint` (`366-388`) formats the whole config | false negatives | derive from `revision` |

**Count:** for Animation Speed, **22 touchpoints** (including tests). For a plain toggle, **12**. The median control in this window is a toggle or popup with a caption, so the lead's "about 6 places" is an underestimate of the code sites and an overestimate of the *semantic* places: there are 6 *kinds* of place (config, model, view build, view update, wiring, test) and 12–22 concrete edits.

### 3.2 Structural invariants that are currently hand-maintained

| Invariant | Where it must hold | How it is enforced today | Failure history |
|---|---|---|---|
| Sidebar selection is one row | table selection, row view `isSelected`, `supports_selection` override, custom pill | `invalidate_sidebar_rows` + `update_nav_cells` + `clear_sidebar_hover` (3 manual passes, `3321-3370`) | REG-063 double pill |
| Focus ring visible on the key control | `focused` cell, CAShapeLayer hidden flag, window `makeFirstResponder` hook, control `becomeFirstResponder` | two independent transitions + painted layer | 5 `fix(settings)` commits |
| Focus order = visual order | `Ui.focus_chains`, `install_focus_chain`, table Tab override, test lists | hand-built vectors | REG-068; keyboard test |
| Page title is 8 pt below the band | constraint `2388`, audit threshold `4972`, `page_header` layout | gate audit only | REG-079 |
| Page padding 24 pt | constraints `2396/2400`, audit `4888-4891` | gate audit only | #86 residual |
| Every control is reachable by a real click | `collect_page_controls` reach check, `attach_page` hides all non-active scrolls | real-input gate only | REG-076 placeholder scroll |
| Pane area equals the content guide | **partially** | `gate_layout_audit` checks the active scroll's top gap and side padding (`4883-4892`); bottom, height, width equality and inactive panes are unchecked | the user's bug (F1) |
| Every page subview is visible when its pane is active | **nowhere** | **nothing** | F2 |
| Timers are exactly the owned set | 5 fields, `qa_timer_count` counts 2 | hand count | F4 |
| Observers are exactly 2 | `observer_count` set to 2/0 by hand | hand count | REG-074 |
| Telemetry never on main | worker + `telemetry_due` | code review + gate line | REG-081 |
| Zero timers when not visible | `SettingsSession::should_poll_telemetry` (`settings.rs:342-344`) | pure test | strong |
| Memory presentation changes only when formatted text changes | `last_memory_presentation` + `set_text` equality | two independent dedupes | REG-075/135 |
| Config write is atomic | `ConfigStore::save` | core test | strong |

---

## 4. State inventory

Counting method: every named mutable slot in the controller, the `Ui` aggregate, the status atomics, thread-locals, process statics, per-view ivars, and the core session/model. **~95 mutable state cells** in the strict sense (34 `Cell<` + 36 `RefCell<` type occurrences = 70, plus 22 plain `bool`/`usize` fields in `Ui` and 3 hand-set counters), plus 29 process statics/thread-locals and 20 core fields if the count is widened to every piece of mutable state the area owns. MEASURED by enumeration + grep.

### 4.1 Controller (`ControllerIvars`, `settings_window.rs:563-603`) — 41

| State | Writer(s) | Reader(s) | Stale when / risk |
|---|---|---|---|
| `id` | new | teardown closure | fine |
| `qa_force_active` | `qa_activate_app` 4336, `qa_simulate_key_window` 5257 | `window_is_active` 2688 | QA only |
| `qa_menu`, `qa_menu_path` | `qa_open_display_menu_and_capture` 3915-3916 | `finish_menu_capture` 3851-3852 | QA only |
| `status` (Arc<StatusInner>) | everywhere | host/gate | see 4.3 |
| `session` | build/actions/sync | everything | single source of truth (good) |
| `ui` | build/teardown | everything | `None` before build and after close; readers must handle |
| `on_close`, `on_focus_change`, `on_recheck_calendar` | new/teardown | close/focus/pane | `on_recheck_calendar` is `RefCell<Option<...>>` so `windowDidBecomeKey` can hold a borrow while calling it (re-entrancy risk) |
| `timer` | schedule_timer | timer_fired/teardown | replaced on every schedule; invalidated |
| `preview_timer` | preview_motion | preview_finished/teardown | fine |
| `clock` | new | `now()` | monotonic |
| `reduced_motion` | new, observer | apply/update | set only on notification; a change before the window opens is read from the workspace at init |
| `suppress_selection` | `select_row` only | `selectionDidChange` | no RAII guard: a panic between set(true) and set(false) leaves the sidebar dead (contained panic → stuck) |
| `first_show` | show | publish_status, show geometry | overloaded (F3/F7) |
| `initial_pane` | configure, prebuild/layout | build/attach | fine |
| `activation_done` | activate_after_menu, show | activate_after_menu | fine |
| `last_memory_presentation` | apply_telemetry_response, prewarm, pane switch, teardown | apply_telemetry_response | three writers, one reader; a pane switch sets it without a sample |
| `build` (BuildState) | configure/advance/fail/teardown | stages | 11 `Option`s, partially filled |
| `telemetry_queue` | request/stop | request/teardown | worker thread |
| `telemetry_samplers` | configure/teardown | request/prewarm | Arc closures over app state |
| `telemetry_in_flight` | request/apply/stop | request | not tied to the posted response; can drop a sample |
| `telemetry_seq` | request | sampler | never validated on apply |
| `park_before` | trim_and_park | maybe_show_park_feedback | survives until a sample arrives; cleared on teardown? **no** (controller dropped anyway) |
| `park_feedback_until` | maybe_show / restore | restore | wall-clock seconds from `now()` |
| `scroll_edge_pending` | clipBoundsChanged/deferred | deferred | fine (coalescer) |
| `preview_runs` | preview_motion | qa_preview_state | fine |
| `last_memory_prewarm` | prewarm | show_pane (10 s window) | 10 s window is a magic constant |
| `preview_started` | preview_motion/preview_finished | qa_preview_state | fine |
| `preview_duration` | preview_motion | **nobody** | dead |
| `preview_restore_key` | preview_motion/preview_rekey | preview_rekey | one-shot |
| `preview_rekey_timer` | preview_motion | preview_rekey | **not invalidated on teardown** |
| `skip_memory_update_once` | **never** | apply_snapshot | dead |
| `pending_switch` | show_pane | post_switch_apply | sentinel `usize::MAX`; cross-window safe by index bound only |
| `memory_refresh_timer` | schedule_memory_refresh | memory_refresh | **not invalidated on teardown** |
| `observer_count` | build_ui/teardown | qa | hand-maintained 2/0 |
| `stress`, `stress_timer` | qa_stress_start | **nobody** | dead (F4) |

### 4.2 `Ui` aggregate (`settings_window.rs:410-432`) — 22 fields (34 slots counting array elements)

`window`, `table`, `bar_separator`, `sidebar_phase`, `sidebar_phase_dot`, `detail`, `page_scroll` (the *current* one), `pages[3]`, `scrolls[3]`, `pane` (current index or MAX), `predisplayed[3]`, `predisplay_in_flight`, `predisplay_cards`, `pane_layout` (queue), `pane_cards_laid_out[3]`, `pane_laid_out[3]`, `pane_layout_scheduled`, `general`/`media`/`memory` handles, `focus_chains[3]`.

Readers of "is pane N ready?" are `layout_next_pane` (1108-1126), `predisplay_next_pane` (1234-1239), `post_switch_apply` (1553-1561), `prebuild_next_pane` (975-1015), `attach_page` (3111-3119), `show_pane` (3228-3248), `build_initial_pane` (2501-2519). They each combine a different subset of `pane_laid_out`, `predisplayed`, `predisplay_in_flight`, `pane`, `scrolls[i].is_some()`. This is the clearest "many readers, one implicit invariant" in the area.

**Staleness examples:** `pane_cards_laid_out` is reset to 0 in `ensure_page` (3067) and advanced only by the card loop; a second pre-display resets the cursor without resetting the flag. `pane_layout` can contain an index twice? `ensure_page` returns early if the page exists, so push happens once per pane; `build_initial_pane` removes the initial index (2516); `layout_next_pane` removes index 0 each non-card turn (1175) — but its `front` is read as `pane_layout.first()` and the *card* branch never removes it, only advances `pane_cards_laid_out` (1151), so the same index stays first until its cards are done. If the pane's stack gains a subview after the cursor passed it (nothing does today), the cursor never revisits.

### 4.3 `StatusInner` atomics (`77-85`) — 7

`open`, `ready`, `visible`, `pending_timer`, `pending_open`, `displayed_bits` (sentinel `u64::MAX`), `window_number` (0 = none). Written from 20+ sites, read from the host/gate. `ready` = `visible && first_show` (2971) — so a window that is visible but whose `show` did not reach the end reports not-ready; `pending_open` is cleared in `present`/`fail`/`close`/`teardown`. `displayed_bits` is set from `session.displayed_current_mb()` which returns `None` while measuring — so the host cannot distinguish "no sample" from "measuring".

### 4.4 Thread-locals and statics — 29 (excluding the 21 gate counters)

`WINDOW` (the one open window), `CURRENT_CONTROLLER` (separate from WINDOW — the selector scheduler uses this one; cleared asynchronously), `LAST_POSITION`, `PREBUILT_SHELL`, `PREDISPLAY_INPUT`, `PREDISPLAY_MONITOR` (`198-207`); `LABELS`, `IMAGE_VIEWS`, `CONTROLS`, `RESTYLE_HOOK`, `LOGO_DARK`, `LOGO_LIGHT` (`views.rs:44-51`); `QA_DARK` (`theme.rs:24`); gate's `TARGET_MONITOR`, `TARGET_KEY_MONITOR`, `TARGET_TIMER`, `TARGET_LINK`, `TARGET` (`gate.rs:637-643`); `BOTTOM_LEFT`, `SETTINGS_WORK_MS`, `PANE_PREBUILDS`, `ACTIVATION_MODE`, `REAL_INPUT`, `WINDOW_ID`, `CONTAINED_PANICS`, `LIVE_CONTROLLERS`, `QA_STRESS_REPORT`; `telemetry::PENDING`, `LIVE_WORKERS`.

**Risk:** `WINDOW` and `CURRENT_CONTROLLER` can disagree (teardown clears both, asynchronously): `schedule_selector_after` reads `CURRENT_CONTROLLER`, `qa_*` read `WINDOW`. `PREDISPLAY_INPUT` is a thread-local set from a monitor on the main thread and read from a scheduled main-thread callback — OK, but its lifetime is global across windows. `LABELS`/`CONTROLS` are global across windows; `clear_theme_registry` at close drops every view reference, so a second window opened before the first's teardown completes would have its registry cleared by the first's close (not reachable today because one window, but it is the reason the "one window" invariant must be explicit).

### 4.5 Per-view ivars — 13

`PanelIvars.style`; `LabelIvars.ink`; `ImageIvars.ink`; `ToggleIvars.focused`, `.ring`; `FocusButtonIvars.on_accent`, `.focused`, `.ring`; `SidebarRowIvars.hovered`; `NavCellIvars.label/.image` (retained, immutable); `BarIvars.fraction`, `.role`, `.track`, `.fill`; `NotchPreviewIvars.silhouette/.scale_x/.scale_y`; `Chip.tone`, `.dark`; `MemoryPane.ledger_active`, `.ledger_dark`. All are AppKit-owned; the risk is duplicated truth (`focused` vs first responder; `BarIvars.role` vs the color it produced; `Chip.tone` vs actual style).

### 4.6 Core — 20

`SettingsModel`: `active_tab`, `visible`, `config`, `displays`, `calendar_auth`, `notch_phase`, `telemetry`, `media_helper`, `revision`. `SettingsSession`: `model`, `action_sink`, `telemetry_sampler`, `light_sampler`, `sample_seq`, `settle_sample_due`, `rapid_sample_due`, `auto_sample_due`, `measuring_footprint`, `unaccounted_baseline`, `session_peak_bytes`, `settled_footprint_bytes`. Plus `SettingsSession` derives `Clone` (`settings.rs:848`) — cloning a session duplicates the timers/baseline while sharing the sink; nothing clones it today, but the derive advertises a copy that is not meaningful.

**Dead/derived duplicates in core:** `SettingsModel::revision` is never consumed by the UI; `sample_seq` is carried in telemetry but never compared; `is_visible` vs `should_poll_telemetry` vs `session.measuring` are three visibility-ish truths.

---

## 5. Performance & memory notes

### 5.1 Where the time goes (measured, from the repo's own traces)

- Open: build stage timings `window` 0.1–14.5 ms, `content` 0.5, `sidebar_header` 3.1, `sidebar_table` 0.9, rows 0.5–1.4, `table_layout` 3.4, footer 1.3, `detail` 2.6, `initial_pane` **23.5 ms** (over the 20 ms ceiling), `make_key` 5.7 ms, `order_front` 0.6, `present` 2.0 (`docs/gate-settings-noninput-final.txt`, open trace). First frame 91–141 ms from request; the status-menu dismissal dominates the 250 ms corrected number.
- Switch: handler 0–2 ms, `main_block_ms=0`, commit 2–10 ms, visible 2–17 ms, 0–2 dropped frames (`docs/gate-settings-switch-final.txt`). Memory page is the cheapest (1–6 ms) because its labels are pre-warmed/pre-sampled; Media is the expensive one (8–16 ms) because of text rasterisation in the first commit.
- Preview: 10–17 ms, 1–2 gaps (ceiling 18/3).
- Idle: 0.004–0.18 % CPU depending on pane; the Memory heartbeat is 5 s and the presentation compare prevents redraws.
- Memory: open 26.3–26.6 MB (2026-12-03 certification), closed 22.7–24.2, graphics 0.00 MB; the 28/24.4 ceilings have ~1.5 MB headroom.

### 5.2 What costs MB

- ~80–120 NSViews per pane × 3 retained panes (≈250–350 views; estimate from the row/control counts in `pages.rs`), each with backing layer + text layer. Retaining all panes measured +6 MB (`docs/settings-redesign-status.md`, "Retaining all three panes adds ~6 MB"); building on demand cost +12–23 ms per switch.
- Pre-drawing all cards added ~2.5 MB settled (`1371-1373`) and pushed open to 31.2 MB in one experiment; the 4-card cap is the compromise.
- Per-control focus `CAShapeLayer` (2 live at most) — negligible.
- Window shadow/backing: neutralised by layer-only panels (REG-073/136). Graphics 0.00 is the design's best property; **do not regress it**.
- Captures (`cacheDisplay`, `CGWindowListCreateImage`) allocate several MB and are wrapped in an autorelease pool (`views.rs:2565-2591`); QA only.

### 5.3 Allocation/thread hot spots

- `schedule_selector_after` spawns a thread per call, with a 2 ms cadence during pre-display (~40 calls/pane) and one per switch. Thread creation is ~20–50 µs and 2 stacks; the sleeps are 2/5/20/24/250 ms. This is the only place in Settings that creates threads on a UI cadence.
- `apply_snapshot` allocates `labels: Vec<String>` and `Vec<&str>` per call (`2862-2866`) even when the display list is unchanged; `sync_popup_items` allocates the current titles vector every call.
- `memory_presentation` allocates ~20 `String`s per sample/pane switch, then compares with the previous presentation (which also allocates). At 0.2 Hz it is fine; on every switch it is 20 allocations.
- `session_log::log` performs `create_dir_all` + `open` + `write` + `flush` per line **on the main thread** in dev builds (44 call sites); the product path calls `bundle_identifier()` per line (an `NSBundle` lookup — SPECULATIVE cost, worth measuring).

### 5.4 What the ceilings actually constrain

The memory ceiling (28 MB) is the binding constraint on any redesign: a SwiftUI host or a fully pre-drawn 3-pane tree both risk it. The latency ceiling is mostly *first paint of newly visible text*, not construction. The right lever is **fewer views and only-visible drawing**, not pre-drawing hidden views.

---

## 6. Testability & observability

### 6.1 What can be tested today, and where

| Layer | Test | Runs where | Catches |
|---|---|---|---|
| Pure model/session | `glance-core/tests/settings*.rs` (~1,600 lines) | Linux | timers, sampling plans, presentations, calendar, persistence contract |
| Window lifecycle/hover | `settings_hover_protocol_live.rs` | Mac, opt-in | close paths, focus callbacks |
| Pane interaction | `settings_interaction_live.rs` (matrix/keyboard/inventory/stress/lifecycle/pixels) | Mac | action effects, focus loop, one selection, fd balance, contrast, memory growth |
| Geometry | `gate_layout_audit` | Mac gate | band, padding, traffic lights, title, scrolled clip |
| Real input | `scripts/real_input_gate.swift` | Mac, user-approved | reachability, key, level, rekey |
| Timing/memory | `scripts/gate-settings.sh` | Mac | open/switch/preview/idle/memory |

**What cannot be tested:** any geometry/visibility invariant (none exists); the focused non-activating-panel path in the interaction harness (it opens background at -10 000,-10 000); backing-scale/display changes; appearance change *during* a pre-display; close during pre-display then fast reopen; the product (non-.dev) logging path; the in-product stress driver (it crashes).

### 6.2 The missing seam

There is no `SettingsView` interface that can be built headlessly or against a fake view tree. Everything is one concrete `define_class!` graph reachable only through AppKit. The pure session is well tested; the view layer is tested only by driving a real window on a Mac. The target design's seam is `PageSpec -> Renderer` where the renderer is an interface (`trait SettingsRenderer`) with an AppKit impl and a recording impl; then geometry/focus/a11y/id completeness are testable on Linux against the recorder, and the Mac test only proves the AppKit impl.

### 6.3 What a user report gives us today

Nothing. In production there is no Settings log line (F11), no crash report correlation (panic prints to stderr), and no geometry record. The user's exact report — which rows were missing, what "clipped" meant, whether it was scrollable, the window size, the screen — is unrecoverable. The first deliverable of any fix should be the trace, not the fix.

---

## 7. Target architecture for this area

### 7.1 Shape: one description, one renderer, one invariant

```rust
// glance-core: the description. No AppKit. Testable on Linux.
pub enum ControlSpec {
    Toggle,
    Segmented { options: &'static [(&'static str, Value)] },
    Popup    { options: &'static [(&'static str, Value)] },
    Stepper  { min: u64, max: u64, step: u64, suffix: &'static str },
    Slider   { min: f64, max: f64, step: f64, readout: ReadoutFmt },
    Button   { kind: ButtonKind, action: ActionId },
    Custom   { kind: CustomKind },          // the notch swatch preview
}

pub struct SettingSpec {
    pub id: &'static str,                   // identifier + test key + trace key
    pub tab: SettingsTab,
    pub section: &'static str,
    pub title: &'static str,                // the one visible label
    pub detail: &'static str,               // the one caption / a11y help
    pub control: ControlSpec,
    pub field: ConfigField,                 // typed lens: get(&AppConfig) -> Value, set(&mut AppConfig, Value)
    pub enabled: fn(&SettingsModel) -> bool,
    pub visible: fn(&SettingsModel) -> bool,
}

pub struct ReadoutSpec {                    // Memory pane: formatted text/bars, not controls
    pub id: &'static str,
    pub kind: ReadoutKind,                  // Text | MonoText | Bar | Chip | Ledger
    pub source: fn(&MemoryPresentation) -> ReadoutValue,
}

pub struct PageSpec {
    pub tab: SettingsTab, pub title: &'static str, pub subtitle: &'static str,
    pub sections: &'static [Section],
    pub settings: &'static [SettingSpec],
    pub readouts: &'static [ReadoutSpec],
}
pub static PAGES: [PageSpec; 3] = [ /* 16 controls + Memory readouts, one table */ ];
```

```rust
// glance-macos: the one deep module. Interface, not a pass-through.
pub struct SettingsUI { /* window, sidebar, pages: [Page;3], one layout owner */ }

impl SettingsUI {
    pub fn build(spec: &'static [PageSpec], session: &SettingsSession, target: &AnyObject) -> Self;
    pub fn apply(&self, page: SettingsTab, model: &SettingsModel);   // active page only, diffed
    pub fn select(&self, page: SettingsTab);                         // isHidden only
    pub fn focus_order(&self, page: SettingsTab) -> &[NSView];       // derived from spec
    pub fn invariants(&self, window: &NSWindow) -> Vec<Violation>;   // ONE place, always compiled
    pub fn trace(&self) -> TraceSnapshot;
    pub fn teardown(self);
}
```

**How the module earns its keep (deletion test):** delete it and the complexity reappears in 16 controls × 12–22 edits, 3 layout systems, a pre-display machine, a focus-chain builder, an accessibility pass and a theme pass. It is deep: a seven-method interface covers build/apply/select/focus/a11y/theme/geometry/trace/teardown.

**Layout, one system:** each page is one `NSScrollView` whose `documentView` is a flipped `NSView` constrained to the clip width and sized by a single vertical stack. The scroll view is constrained **once** to the content guide (top/leading/trailing/bottom constants from `PageMetrics`, a single struct). No frames, no autoresizing, no copies, no per-card forced layout. Rows are `NSStackView`s built by one `row(spec)` factory; cards are only a visual style on a row group.

**Visibility, one bit:** `NSScrollView.isHidden` per page. Nothing hides arranged subviews; no alpha tricks. If first paint must be bounded, bound the *number of rows* by using a view-based `NSTableView` per page (reusable row views, one row class per `ControlSpec` kind) — the System Settings architecture, which also bounds memory to the viewport. The current pages are small enough (16 controls + ~12 readouts) that either works; the table is the better bet for the ceilings and for growth.

**Invariants in one place** (`invariants()`; every check is a rect/flag comparison, no AppKit mutation):
1. `window.contentView.frame == window.contentLayoutRect` (full-size content).
2. For every built page: `scroll.frame == guideRect.inset(PageMetrics)`.
3. `doc.width == clip.width`; `doc.height == stack.fittingSize.height`; the page's expected row count equals the spec count.
4. Active page: every arranged subview `!isHidden && alpha == 1 && height > 0`.
5. Every spec id exists exactly once in the view tree; every setting view has that id.
6. Focus walk == spec order (including the sidebar first/last).
7. Every focusable control has a non-empty accessibility label and (for value controls) value.
8. Title top == band + 8; no traffic-light intersection; scrolled hairline consistent.
9. Sidebar: exactly one selected row and at most one hovered.
Called at the end of `build`, `select`, `windowDidResize`, `viewDidChangeBackingProperties`/screen change, appearance change; logged as one line; gate fails on any violation. **This is the single change that would have caught the user's bug and would make the next one impossible to ship.**

### 7.2 What it replaces, in numbers

| Metric | Today | Target (estimate) | How estimated |
|---|---:|---:|---|
| Settings-window source lines | 10,793 | 2,300–3,000 shipped | spec 150 + renderer 800 + page custom views 450 + window/controller 400 + telemetry 110 + theme 90 + session_log/trace 150; excludes tests |
| Shipped QA/gate lines | ~1,600 (`gate.rs` + `qa_*` + stress) | 0 shipped; ~1,600 in a harness crate | F4/F8 |
| Controls | 16 | 16 | unchanged |
| Lines per control | ~675 (10,793/16) incl. gate/QA; ~575 excluding them | ~60–100 incl. spec row and core binding | 16 rows + renderer amortised |
| Hand edits per new setting | 12–22 | 1 (spec row) + 1 (core field, if new) | §3 |
| Mutable state slots | ~95 | ~10 (`WindowState`, `[PaneState;3]`, `Timers`, `Observers`, `TelemetryState`, `session`, `appearance`, `trace`, `pending_action`, `ui`) | §4 |
| Layout systems | 3 | 1 | §1/§6 |
| Forced layout calls | 21 `layoutSubtreeIfNeeded`, 14 `displayIfNeeded` | 0 in product (gate only) | grep |
| ObjC entry points / unsafe | 94 methods, 278 `unsafe` occurrences | ~40 / ~100 (typed objc2, no raw custom sends) | estimate |
| Log/env branches in product | 15 `GLANCE_*`, 3 args | 1 diagnostic switch (`GLANCE_DEV_DIAG`) or none | F8 |

**Memory/latency risk of the target:** fewer views, no hidden pre-draw, visible-only drawing → expected open ≤ today (26.5 MB), first switch ≤ today (same CA commit, fewer views). The risk is the single Auto Layout solve at pane install (~20 ms measured for a *constrained* scroll added to a populated window). Mitigate by constraining the scroll **once before any pane content exists** (the placeholder's lesson) and by building rows after the scroll is constrained — then the solve is one layout pass on an empty container, which the staged build already measures at 0.6–2.6 ms.

### 7.3 Migration path (always shippable)

1. **Instrument (1–2 days, no visual change).** Add `invariants()` with checks 1–4 and 9 to today's code; log one line at show/switch/resize/scale; fail the gate. This finds the user's bug and freezes the current geometry contract. Also fix F4 (delete or restore `qaStressTick:`) and add the selector-registry test.
2. **Chrome (2–3 days).** Extract window/sidebar/detail into `SettingsChrome`; delete the placeholder scroll and constrain every pane scroll to the guide once (keep one scroll per pane, all constrained). Measure the install solve; if it regresses, do the single layout before adding content, not a frame copy.
3. **General page as `PageSpec` (1 week).** One table row per control; one renderer; one applier. Delete `start_general`/`finish_general`/`update_general` and 11 handlers. The motion swatch stays `Custom`.
4. **Media page (2–3 days).** Same; `ReadoutSpec` for the chips; keep the calendar CTA as a `Button` with an `ActionId`.
5. **Memory page (1 week).** `ReadoutSpec` for cockpit/breakdown/ledger; one `buttons` section; delete the bespoke `update_memory` field-by-field writes (keep the presentation compare at the session boundary).
6. **Delete the pre-display/prebuild machinery (3–4 days).** Build all pages before show or in one post-show turn; measure first switch. Delete `predisplay*`, `PREDISPLAY_*`, `PANE_PREBUILDS`, the input monitor, `schedule_selector_after`'s thread-per-tick, `predisplayed`, `pane_layout*`, `pane_cards_laid_out`.
7. **Move gate/QA out (3–5 days).** A `settings-harness` test crate/binary; product env branches go to `SettingsRequest` data (`placement`, `level`, `activate`); trace via `os_signpost` feature; delete `gate.rs`/`ca_trace.rs` from `src`.

Each step keeps the window working; steps 1–2 are the ones that address the user's bug.

### 7.4 Alternatives, honestly compared

| Option | Maintainability | Memory risk vs 28 MB | Latency risk vs 17 ms / 1 drop | Graphics 0 MB | Build/ship risk | Verdict |
|---|---|---|---|---|---|---|
| **A. Declarative spec + one AppKit renderer (above)** | High: one table, one renderer, one invariant | Low: fewer views; no hidden pre-draw | Low–medium: first paint of visible rows; needs one measurement | Keeps layer-only panels | Low: pure Rust/objc2, no new target | **Recommended** |
| B. SwiftUI-hosted settings via a small Swift target (`NSHostingView`) | High for layout/state (SwiftUI declarative, previews) | **Medium–high, unmeasured**: SwiftUI/Combine runtime + hosting view + its own text/layout caches; likely +8–15 MB; risks the 28 MB ceiling with ~1.5 MB headroom | Medium: SwiftUI layout on first appearance is unmeasured; window-server text commit similar | Plausible (CA, not Metal) but unproven; any SwiftUI effect/material can pull a graphics path | High: new toolchain in CI, second language, bundle identity/signing, gate scripts, `cargo`-only release pipeline | **No** without a prototype measurement; the user asked for efficiency, not a second stack |
| C. Pure AppKit, NSGridView/NSStackView everywhere (no spec table) | Medium: removes frames/masks and forced layout, but 16 controls × 12 edits remain | Low | Medium: ~250–350 views all in one solve; the 20 ms solve returns | Yes (same panels) | Low | Good stepping stone (step 2), not the destination |
| D. Keep current design + add invariant checks only | Low: the state machine and hand edits remain; each new setting re-opens the class | Current | Current | Current | Lowest | Buys diagnosis, not a step change. Do it *first* (step 1), don't stop there |

**Recommendation:** A, with 1 and 2 as the first shippable slices. B is the only option that could be *more* maintainable per line, but it cannot be justified against a 28 MB ceiling with 1.5 MB headroom without a measured prototype, and it doubles the build/toolchain surface for one window. C is a useful intermediate if the spec table slips.

---

## 8. Cross-area observations

- `crates/glance-app/src/main.rs:1243-1445`: the `SettingsRequest` (config clone, displays clone, four `Arc` closures, sampler state) is still built inside `overlay.update`, i.e. inside the Rune frame. REG-070 is only half fixed (the *build+show* is deferred; the request allocation and machine borrow are not). The audit's stall budget should count this.
- `crates/glance-app/src/main.rs:2667`: `qa_stress_start` (F4) — the app-level soak harness is the only caller and will abort.
- `crates/glance-app/src/main.rs:1156`: `settings_window::sync` is called for every config/phase/display/calendar/media push, which triggers the all-pane re-apply in F14.
- `crates/glance-core/src/settings.rs:111`: `APP_VERSION_LABEL = "1.3.3"` is a second version source (REG-109 guards it); any release step touches it.
- `crates/glance-core/src/settings.rs:848`: `SettingsSession: Clone` duplicates timer/baseline state while sharing sinks; remove the derive or make the clone semantics explicit.
- `crates/glance-core/src/settings.rs:342-344`: the zero-timer invariant (`visible && tab == Memory`) is the best-designed invariant in the area — pure, one predicate, one test. The view layer has no equivalent.
- `crates/glance-core/tests/regression_guards.rs`: several guards grep the *source text* of `settings_window.rs` (e.g. `reg_143` checks `advanceBuild:` guarded, `reg_145` checks the `first_show` guard, `reg_073` checks layer-backed pages). These tests are coupled to line shapes and will fight the refactor; they should assert behaviour or be rewritten with it.
- `crates/glance-macos/src/settings_window/views.rs:2495-2539`: the window/appearance path can set the *app* appearance (`set_app_appearance`) from a QA path; product should never restyle the whole accessory app. Cross-check with the notch/theme auditor.
- `crates/glance-core/src/contrast.rs`: the Settings palette "mirrors `glance-ui`'s Monochrome Studio palette exactly" (`theme.rs:3`) — two palettes, 125 pairings, one source of truth asserted by contrast tests; any design-token work must keep both.
- `crates/glance-macos/src/memory.rs`: the telemetry samplers (`sample_procwatch_telemetry`, `procwatch::usage`) are owned by the memory auditor; Settings calls them on a worker but also `light()` in `prewarm_memory_values` on the main thread (`3184`) — a cheap sampler, but it is a main-thread telemetry call in the pre-display path, contrary to the "telemetry never on main" rule. Worth a cross-check with the memory auditor.
- `docs/settings-redesign-status.md` and `docs/regressions.md` are the de-facto architecture docs for this area; the ADR set has no Settings ADR. A target design should become ADR 0006.

---

## 9. Open questions for the user / lead

1. **Default size.** At 720×500 the General page needs ~559 pt, so Privacy & System is below the fold by design (issue #86 P2). Do we (a) raise the default height to ~620, (b) compress rows to fit, or (c) keep it and make the scroll affordance obvious? This decision changes what "clipped" means in the user's report and whether the gap was partly expected.
2. **Memory headroom.** The 28 MB open ceiling has ~1.5 MB headroom. Is a +2–4 MB design acceptable if it removes the whole pre-display/frame-copy class, or is the ceiling fixed? (I believe the target design is ≤ today, but the answer bounds the alternatives.)
3. **Swift target.** Is a small Swift/SwiftUI target acceptable at all (build, signing, CI), or is "Rust + objc2 only" a hard constraint? (Recommendation: hard constraint.)
4. **Gate code in product.** May `gate.rs`/`ca_trace.rs`/`qa_*` move to a separate harness crate/binary, changing `scripts/gate-settings.sh` and the live-e2e scripts? This is the prerequisite for "the shipped path is the tested path".
5. **The in-product soak harness.** Keep `--glance-harness=settings-soak` (fix `qaStressTick:`) or delete it in favour of the interaction harness? It is currently unreferenced by any script.
6. **Log budget.** Is an always-on bounded Settings trace (ring buffer, dumped on anomaly/close into `Glance.log`) acceptable, or must the product stay silent? Without it the next report is equally blind.
7. **Focus-ring ownership.** Keep the custom `setGlanceFocusVisible:` protocol (it exists because AppKit skips transitions for NSButton subclasses) or switch to standard focus rings and accept AppKit's look? This is a visual/product call.

---

## 10. Coverage table

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-macos/src/settings_window.rs` | 5,834 | yes (1–5,834) |
| `crates/glance-macos/src/settings_window/views.rs` | 2,732 | yes (1–2,732) |
| `crates/glance-macos/src/settings_window/pages.rs` | 1,104 | yes (1–1,104) |
| `crates/glance-macos/src/settings_window/gate.rs` | 740 | yes (1–740) |
| `crates/glance-macos/src/settings_window/ca_trace.rs` | 141 | yes |
| `crates/glance-macos/src/settings_window/telemetry.rs` | 109 | yes |
| `crates/glance-macos/src/settings_window/theme.rs` | 90 | yes |
| `crates/glance-macos/src/settings_window/session_log.rs` | 43 | yes |
| `crates/glance-core/src/settings.rs` | 1,421 | yes (1–1,421) |
| `crates/glance-core/src/config.rs` | 314 | yes (1–314) |
| `crates/glance-macos/tests/settings_interaction_live.rs` | 1,528 | yes (1–1,528) |
| `crates/glance-macos/tests/settings_window_qa_live.rs` | 215 | yes |
| `crates/glance-macos/tests/settings_hover_protocol_live.rs` | 209 | yes |
| `crates/glance-macos/tests/settings_window_live.rs` | 111 | yes |
| `crates/glance-core/tests/settings_session.rs` | 791 | yes (function inventory; all tests) |
| `crates/glance-core/tests/settings.rs` | 273 | yes (function inventory) |
| `crates/glance-core/tests/settings_edges.rs` | 232 | yes (function inventory) |
| `crates/glance-core/tests/settings_hover.rs` | 190 | yes (function inventory) |
| `crates/glance-core/tests/settings_effects.rs` | 77 | yes (function inventory) |
| `crates/glance-core/tests/tray_and_config_session.rs` | 378 | yes (function inventory; Settings-related tests read) |
| `scripts/gate-settings.sh` | 255 | yes |
| `docs/regressions.md` | 210 | yes (all rows; 46 mention Settings) |
| `docs/settings-redesign-status.md` | 663 | partial: 1–400 (status, targets, focus A/B, real-input certification, staging, latency slice) |
| `docs/gate-settings-noninput-final.txt`, `gate-settings-switch-final.txt`, `gate-settings-redesign.txt`, `gate-ca-final.txt`, `gate-hover.txt`, `gate-latency-final*.txt` (sampled), `v133-perf-residuals.md` | — | evidence excerpts read (frames, traces, stage timings, switch/memory numbers) |
| Git history: 67 commits touching `settings_window.rs`/`settings_window/*`, all 24 `fix(settings)` commits, `16cd5f6`/`ad822ad` (qaStressTick), `d0aafbc` (frame copy), `a815876`/`33e56a6` (skip flag), `2710cab`–`a709d32` (#84), `7fa475c`/`94941b1`/`fae4d0f` (#79) | — | log + selected `git show` (not every diff line) |
| Issues #62, #79, #84, #86 (body + comments) | — | yes |

**Commands used for counts** (all read-only, repo at `02629e6`): `grep -o '\bunsafe\b'` → 278; `grep -o 'msg_send!'` → 84; `grep -o '\bCell<'` → 34; `grep -o '\bRefCell<'` → 36; `grep -c '#\[unsafe(method'` → 94; `grep -o 'objc_guard::guarded'` → 89; `grep -o 'trace_mark('` → 109; `grep -o 'gate::'` → 125; `grep -o 'session_log::log('` → 44; `grep -o 'GLANCE_[A-Z0-9_]*' | sort -u` → 15; `grep -c 'pub fn qa_'` → 51; `grep -n 'layoutSubtreeIfNeeded'` → 21; `grep -o 'displayIfNeeded'` → 14; `wc -l` totals 10,793; settings test files 3,626 lines + 378 tray/config.
