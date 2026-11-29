# Settings redesign (#84) — status, measurements, residuals

Worktree `wt/t84`, branch `ticket/84-settings-redesign`, based on `97e6ae7`. Not merged.

The gate is `scripts/gate-settings.sh` (real `com.heyimteee.glance.dev.gate` bundle via
LaunchServices, TextEdit frontmost, real status-menu open with no pre-activation, real clicks
through `NSApplication`). It is red on `97e6ae7` (`docs/gate-settings-red-1.3.2.txt`) and this
document records the redesign's current numbers (`docs/gate-settings-redesign.txt`).

## What changed in this slice

- **SettingsPresenter/activation.** `open_or_focus` now creates only the controller shell and
  schedules `configure + show` on the next main-queue turn; it no longer builds inside the Rune
  frame. User-initiated opens use `focus::activate_settings_app()` →
  `activateIgnoringOtherApps(true)` (the documented escape hatch for accessory apps), then
  `makeKeyAndOrderFront`. Background/harness opens keep `orderFrontRegardless` and do not activate.
- **Click patches deleted.** `SettingsWindow.sendEvent:`, `background_mouse_down`,
  `drain_queued_mouse_up`, the Toggle/Focus mouseDown overrides and the NavCell/SidebarRow
  hitTest/mouseDown forwarding are gone. Labels, icons, rows and cells return `nil` from
  `hitTest:` so clicks reach the NSTableView, which owns selection.
- **Chrome.** `NSSplitViewController` replaced with a plain container (`sidebar` + `detail` with
  frames/autoresizing). Window construction dropped from 33 ms to a few ms.
- **Retained panes.** Each pane owns its `NSScrollView`; switching is a z-order/`isHidden` toggle,
  not `setDocumentView` + whole-tree layout. Panes the user did not open are built on the turns
  after the first frame (`prebuildNextPane:`), so a first tab switch does not construct a pane.
- **Geometry.** The frame origin is computed once before `orderFront` from the notched screen's
  visible frame / remembered origin. No `center()`, no autosave.
- **Calendar.** `SettingsRequest` carries `on_recheck_calendar`; it runs on open, on
  `windowDidBecomeKey`, and when the Media & Calendar pane appears. The request path is unchanged
  in this slice (sequential events→reminders and the Denied CTA poll are still to do).
- Harness cheats removed from the gate paths (no `.regular`, no `qa_activate_app`, no
  background-only cold open). The older harnesses still contain theirs; they are not used by the
  gate.

## Target table (v1.3.2 → redesign, same gate, same Mac)

| # | Target | v1.3.2 (`97e6ae7`) | Redesign now | Verdict |
|---|---|---|---|---|
| 1 | Cold open first frame <150 ms, active+key, first click works | open 96 ms, first frame 109 ms, `active=false key=false` | open **80 ms**, first frame **107–141 ms** (run variance), **active=true key=true**, first click changes the pane | **PASS (borderline)** |
| 2 | Click → visible ≤8.3 ms, zero dropped frames | switch 45–66 ms, visible 131–150 ms, 1–2 gaps | switch **16–26 ms**, visible **104–111 ms**, 1–2 gaps | **FAIL** |
| 3 | No main-thread block >8 ms | open gap 108 ms; switch 45–66 ms | open gap **23 ms**; switch **16–26 ms** | **FAIL** |
| 4 | Zero moves/resizes after show | 1 move (720→1030 width) | **1 move (720→1030 width)** | **FAIL** |
| 5 | Idle CPU ≈0 on every pane | General 1.0 %, Memory 0.7 % | General **0.38 %**, Media 0.12 %, Memory 0.07 % | **FAIL (General)** |
| 6 | Calendar immediate + persists | 0 rechecks; no re-read on open | **3 rechecks** (open, key, pane); update survival informational | **PASS (re-read)** |
| 7 | Real-use memory | open 34–37 MB, after close 27–28 MB | open **38.8 MB** (retained panes), after close **27.1 MB**, baseline 12.5 | **Over** |

## Why the remaining targets miss (measured, not guessed)

- **Targets 2/3 (switches).** Pane construction is off the click (`prebuilds=2`, and a switch to an
  already-visited pane measured 2.3 ms inside `show_pane` in the instrumented run). The 16–26 ms is
  in the click path before `show_pane`: `NSTableView` hit-test/tracking and the main-queue turn that
  delivers the click, plus the first unhide of a pane's scroll view. Pre-laying a pane out behind
  the active one (with `layoutSubtreeIfNeeded`) did not remove it. Next: signposts inside
  `NSTableView.mouseDown:`/selection and chunk the pane's first layout; consider
  `NSScrollView.drawsBackground = false` + layer-backed rows.
- **Target 4 (resize).** After show the window grows from 720×500 to 1030×500, exactly the pane's
  fitting width (760 pt column + 48 pt margins + 210 pt sidebar). Setting translates-autoresizing
  on the container/sidebar/detail and laying out before `orderFront` did not stop it, so a
  constraint chain still crosses into the window. Next: give the content view an explicit
  720×500 width/height constraint pair with priority 1000 against the window, and let the scroll
  view clip the 760 pt document (or wrap the document in a fixed-size container).
- **Target 5 (General idle).** Media and Memory idle at 0.06–0.12 %; General is 0.38 % after a
  1.2 s settle (1.10 % before it), so the preview animation was part of it but something General-
  only still wakes ~3 times a second. Needs a `sample(1)` of the idle process; candidate: the
  motion-preview spring's CADisplayLink or a General-pane observer.
- **Target 7 (memory).** Retaining all three panes adds ~6 MB (39.3 MB open vs 33–37 MB when panes
  were built on demand). After close the process keeps ~14.9 MB over baseline even after a
  `malloc_zone_pressure_relief` and a 2 s wait; AppKit/text-system caches are not returned. The
  `26 MB` ceiling in the gate is the v1.3.2 *background-mode* number; per the #84 comment the
  ceilings are to be agreed after measuring real use. The measured redesign values are 39.3 MB
  open / 27.4 MB close with a 12.5 MB pre-open baseline.

## Next steps

1. Finish targets 2/3: signpost the NSTableView click path, then chunk the pane first-layout.
2. Fix target 4 with an explicit content-size constraint / clipping container.
3. Re-measure target 5 after the preview settles; if it persists, `sample` the idle process.
4. Decide the real-use memory ceilings with the user; reduce retained-pane cost (build Media and
   Memory only after a first switch, or drop the third pane's scroll view on close).
5. Calendar: sequential events→reminders, re-arm after completion, Denied CTA poll.
6. Migrate the older harnesses off `.regular`/`qa_activate_app`/background-only opens.
