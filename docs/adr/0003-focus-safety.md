# ADR 0003 — Focus safety: explicit keys, explicit Shelf, non-activating Settings

- Status: Accepted for Glance v1.2; amended for Glance v1.3 (#60, clipboard shape);
  amended 2026-12-06 (#97, non-activating Settings with no focus restore; spec #88 decision 11);
  amended 2026-12-07 (#155, Settings keys on open only while Glance is already active);
  amended 2026-12-08 (#155, page first then keyboard: the click handover waits for the click to
  end, the page transaction to commit and a post-click display tick; the later of the commit and
  the tick hands over, and a key request settled by the commit observer is posted to the next
  normal run-loop turn so Core Animation flushes it in one turn);
  amended 2026-12-08 (FAST-135, final visible-only verifies the proved hidden tier and runs the
  same visible memory stages)
- Date: 2026-11-27 (Settings contract amended 2026-12-06, 2026-12-07 and 2026-12-08)
- Tickets: #45, #48 (completion #47); #60 hover-scoped paste; #97 Settings focus restore;
  #155 inactive Settings must not take the keyboard; v1.3 review clipboard note
- Related: [ADR 0002](0002-media-session-truth.md)

## Context

A menu-bar notch is only useful if it stays out of the user's way. v1 requested overlay keys
when the notch expanded, which could take keyboard focus from the frontmost app; Settings
activation could also leave the user in Glance after the window closed. The Shelf needs
keyboard input (Space, Cmd+C/V), but only when the user has deliberately selected it.

## Decision

### The notch never asks for keys by default

- The overlay uses Rune `KeyPolicy::Explicit`: hover, media, compact and automatic reveals do
  not request keys. The panel is non-activating and uses `acceptsFirstMouse` so the first
  media click works without a prior focus click.
- Only an explicit Shelf item/tab selection calls `RequestOverlayKeys`. Collapsing the notch
  calls `ReleaseOverlayKeys`; leaving the Shelf releases them as well.
- The pure state machine owns the decision; the macOS adapter only forwards the resulting
  `PlatformCommand`.

### `Cmd+V` is borrowed only while the notch is hover-expanded

- Hovering still never requests keys. Instead, when the notch is expanded and the real pointer
  is inside it, Glance claims one temporary system-wide `Cmd+V` through Rune's runtime shortcut
  API (Carbon `RegisterEventHotKey`, no Accessibility permission). The pure machine emits
  `SetShelfPasteShortcut { enabled: true }`; a synthetic keep-open hover from an asynchronous
  paste result never counts as pointer presence.
- The registration is released on the first pointer-left event, before the collapse delay, and
  again on collapse, compact/warm/deep dormant, display suspend, force Deep Dormant and quit.
  Register and release requests are idempotent, so re-entering the notch cannot churn the
  native grab. This scoped paste hotkey is the only keyboard capture Glance performs on hover.
- A press is accepted only in that exact state. It switches the notch to the Shelf tab and hands
  the same bounded pasteboard read to the platform adapter as the explicit Shelf path. It never
  calls `RequestOverlayKeys`, never activates Glance, and never becomes a keyboard mode of its
  own.
- If Carbon reports a conflict, the app logs the owner once and falls back to clicking the Shelf
  tab; it does not retry the chord in that session and there is no focus-taking fallback.
- `BackgroundMode` drops the register command together with every `RequestOverlayKeys`. The gate
  asserts the hover stage emitted the registration, that it was suppressed, and that no native
  registration survived (`forwarded=0`, `suppressed>=1`, `registered=false`).
- macOS secure input keeps `Cmd+V` with the focused password field. Because the grab lives only
  while the pointer is over the notch, normal pasting returns the moment the pointer leaves.

### Shelf clipboard shape

- `Cmd+C` writes the whole visual-order selection in one pasteboard write: each file is a file
  URL (with its bookmark) and each selected text snippet is a **separate** plain-text pasteboard
  item, so a target can keep the sources apart.
- A drag carries one payload. A multi-text drag therefore joins the selected snippets with
  `"\n"` in visual order, stopping at the bounded text cap; it never concatenates files into the
  text payload.

### Settings is a non-activating panel with no focus restore
- A user-initiated Settings open orders the panel front. It makes the panel key **only when
  Glance is already the active app**; the single rule is
  `glance_core::settings::settings_may_take_keys` (ADR 0003 amendment for #155).
- When another app is active, the panel stays non-key: opening it never takes the keyboard from
  the user's app. The shipped window is a non-activating `NSPanel`:
  `orderFrontRegardless` and no `makeKeyWindow`.
- A non-key panel is a **normal-level** window. It is ordered in front when it opens, and the
  user clicking another window — in the same app or a different one — puts it behind exactly like
  a normal window, whether or not Settings was ever key. Only a keyed panel floats; losing key
  returns it to normal. The level decision is one pure function,
  `glance_core::settings::settings_panel_level`. `GLANCE_SETTINGS_ABOVE_DISCORD` keeps its
  floating+1 calibration override in every state. A workspace activation no longer changes the
  level; it only cancels a pending click handover.
- The first click inside Settings is still delivered to the control under the pointer: the custom
  controls implement `acceptsFirstMouse:`, and a left click on a user-opened panel is acted on
  while the panel is not key. The page change and its first frame happen first; only then does
  the product hand the keyboard over. `SettingsKeyHandover` is the one owner of that sequence
  (`Waiting -> ClickInFlight -> HandoverDue -> Committed -> Presented -> Key`):
  `canBecomeKeyWindow` declines AppKit's click-to-key funnel while waiting; the mouse-up or the
  end of a control's tracking loop ends the click; a run-loop observer ordered after Core
  Animation's commit observer records the page transaction commit; and a one-shot display link
  consumes the first post-click display tick. The three conditions are orthogonal — click ended,
  transaction committed, frame ticked — and the later of the commit and the tick hands over, so
  a tick that lands 44–52 µs before the commit is remembered instead of waiting a full frame for
  the next one. A tick alone never requests the key before the commit, so it cannot advance the
  state. When the commit observer is the second boundary, order `2_000_001` is already after
  Core Animation's own `2_000_000` commit observer for that turn, so the key request is posted to
  the run loop's next wakeup (`CFRunLoopPerformBlock`, no timer and no delay). That moves the key
  transition into the next turn instead of adding it behind an already-flushed one. `Presented` —
  the window between the commit observer asking for the key and the block acting on it — is part
  of the pending handover, so an app switch there cancels the queued request. In the wave-3 hidden
  trace the block ran 30–52 µs after `ho_commit` and `ho_key_begin` followed 58–86 µs after it,
  but 2 of the 3 tick-first runs still split the switch into two 14–17 ms gaps; the remaining
  gaps are the notch focus dispatch after `windowDidBecomeKey:`, not the commit ordering. One
  tick-first run coalesced to a single 30 ms gap. Once `makeKeyWindow()` has keyed the panel,
  the handover finishes the key-window redraw and its Core Animation commit in that same normal
  run-loop turn with `displayIfNeeded()` and `CATransaction::flush()`, so a display tick cannot
  land between the key call and the commit and split the transition across two late frames.
  This is still not a delay, timer or retry: it only performs the flush the run loop would do at
  `BeforeWaiting` before another tick can interleave. The wave-4 hidden runs (5, binary sha256
  `9f052f7c…`) measured one late gap on every first switch — 33.4, 31.3, 41.7, 31.8 and 33.3 ms —
  against wave 3's 41.7, 28.5, 33.3, 30.2 and 31.7 ms. The 1-drop ceiling was met 5/5 instead of
  3/5, but total stall did not fall (mean 34.3 vs 33.1 ms): the two 14–17 ms gaps were merged into
  one 30–42 ms gap, not removed. The key transition itself stayed 13.6–15.0 ms;
  `displayIfNeeded()` took 11.1–13.1 ms and the flush 3.0–7.1 ms in the same turn, so the work was
  serialized rather than shortened. The handover re-checks
  `settings_may_take_keys`, the open generation, the phase and visibility; closing, resigning,
  an app switch or a new open cancels it. There are no delays, timers or retries in the path.
- A click into Settings therefore costs one keyboard transition after its frame. In the hidden
  trace that is one long inter-frame gap after the click's frame, not a late page change; the
  handover is reported and never moved outside the gate's measured window.
- Closing Settings activates nothing. There is no captured "previous app", no restore session
  and no activation request on close. A user who switched apps while Settings was open stays
  where they are, and a user who never left their app stays there too.
- Background/gate opens use `show()` only: the window is created hidden and ordered in
  without activation, key capture or a restore target. A synthetic gate click must not key a
  background window either.
- `GLANCE_SETTINGS_ACTIVATION_DEBUG=after-menu|immediate` keeps the two legacy activating
  experiments for the gate/A-B harness only. They activate on open; they do not restore on
  close, and the shipped default never selects them. Even there, keying is declined when the
  activation did not actually make Glance active.
- Closing Settings releases the Rune host/runtime; the next open recreates it lazily.

### The release gate is background-safe and split by mode

- `BackgroundMode` is enabled by `GLANCE_BACKGROUND` or the gate env and drops every
  `RequestOverlayKeys` and the hover-scoped paste registration before the native overlay. The
  Shelf/hover stage proves both suppression paths (`forwarded=0`, `suppressed>=1`,
  `registered=false`).
- Every gate stage records frontmost app, key window, cursor position and Glance activation
  before/after; any change fails the run.
- `--functional` runs every stage on a busy host and reports memory evidence without
  certifying ceilings. `--final` is the quiet-host certification; both require the focus,
  cursor, key, Settings timer/host-release and FD invariants.
- `--final --visible-only` (FAST-135, user approval 2026-12-08) verifies the same bound
  calibration record, focus strings and production identity, proves that the proved app,
  the measured `dist/Glance.app` and the production app are the same code, then requires
  `glance-gate proved --app` for exactly that app before starting anything visible. It then
  runs the same visible memory stages and prints the same final verdict plus the proving run.
  Plain `--final` keeps its hidden tier.

## Consequences

- Glance does not need Accessibility permission for its core notch/Shelf interaction.
- Opening Settings never changes the frontmost app and never takes the keyboard from it. The
  panel is reachable while the user keeps working; it becomes key only when the user clicks into
  it, and a close cannot activate or restore an app.
- A background gate or live test can exercise the notch, Settings and Shelf while the user
  keeps working in another app; it cannot take keys or move the cursor.
- The Shelf's keyboard affordances are deliberately narrower: Space/Cmd+C/Cmd+V work only
  after an explicit Shelf selection, not merely because the notch is open. The one addition is
  the hover-scoped `Cmd+V` above, which routes a paste into the Shelf without taking focus and
  disappears with the pointer.
- The final memory certification still requires a quiet host; the functional mode is
  evidence, not a release certification.
