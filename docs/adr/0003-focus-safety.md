# ADR 0003 — Focus safety: explicit keys, explicit Shelf, restorable Settings

- Status: Accepted for Glance v1.2
- Date: 2026-11-27
- Tickets: #45, #48 (completion #47)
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

### Settings yields and restores focus

- A foreground Settings open starts a one-shot `SettingsFocusSession` that records the
  previous frontmost app, yields activation to Settings, and restores the previous app on
  close. A user app switch invalidates the restore target so closing Settings never steals
  focus back.
- Background/gate opens use `show()` only: the window is created hidden and ordered in
  without activation, key capture or a restore target.
- Closing Settings releases the Rune host/runtime; the next open recreates it lazily.

### The release gate is background-safe and split by mode

- `BackgroundMode` is enabled by `GLANCE_BACKGROUND` or the gate env and drops every
  `RequestOverlayKeys` before the native overlay. The Shelf stage proves the suppression path
  (`forwarded=0`, `suppressed>=1`).
- Every gate stage records frontmost app, key window, cursor position and Glance activation
  before/after; any change fails the run.
- `--functional` runs every stage on a busy host and reports memory evidence without
  certifying ceilings. `--final` is the quiet-host certification; both require the focus,
  cursor, key, Settings timer/host-release and FD invariants.

## Consequences

- Glance does not need Accessibility permission for its core notch/Shelf interaction.
- A background gate or live test can exercise the notch, Settings and Shelf while the user
  keeps working in another app; it cannot take keys or move the cursor.
- The Shelf's keyboard affordances are deliberately narrower: Space/Cmd+C/Cmd+V work only
  after an explicit Shelf selection, not merely because the notch is open.
- The final memory certification still requires a quiet host; the functional mode is
  evidence, not a release certification.
