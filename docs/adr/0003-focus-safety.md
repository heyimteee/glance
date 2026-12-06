# ADR 0003 — Focus safety: explicit keys, explicit Shelf, non-activating Settings

- Status: Accepted for Glance v1.2; amended for Glance v1.3 (#60, clipboard shape);
  amended 2026-12-06 (#97, non-activating Settings with no focus restore; spec #88 decision 11)
- Date: 2026-11-27 (Settings contract amended 2026-12-06)
- Tickets: #45, #48 (completion #47); #60 hover-scoped paste; #97 Settings focus restore;
  v1.3 review clipboard note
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
- A user-initiated Settings open orders the panel front and makes it key without activating
  Glance or taking activation from the user's frontmost app. The shipped window is a
  non-activating `NSPanel`: `orderFrontRegardless` followed by a deferred `makeKeyWindow`.
- Closing Settings activates nothing. There is no captured "previous app", no restore session
  and no activation request on close. A user who switched apps while Settings was open stays
  where they are, and a user who never left their app stays there too.
- Background/gate opens use `show()` only: the window is created hidden and ordered in
  without activation, key capture or a restore target.
- `GLANCE_SETTINGS_ACTIVATION_DEBUG=after-menu|immediate` keeps the two legacy activating
  experiments for the gate/A-B harness only. They activate on open; they do not restore on
  close, and the shipped default never selects them.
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

## Consequences

- Glance does not need Accessibility permission for its core notch/Shelf interaction.
- Opening or closing Settings never changes the frontmost app. Settings is reachable and key
  while the user keeps working, and a close cannot pull a previous app forward.
- A background gate or live test can exercise the notch, Settings and Shelf while the user
  keeps working in another app; it cannot take keys or move the cursor.
- The Shelf's keyboard affordances are deliberately narrower: Space/Cmd+C/Cmd+V work only
  after an explicit Shelf selection, not merely because the notch is open. The one addition is
  the hover-scoped `Cmd+V` above, which routes a paste into the Shelf without taking focus and
  disappears with the pointer.
- The final memory certification still requires a quiet host; the functional mode is
  evidence, not a release certification.
