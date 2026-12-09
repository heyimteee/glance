# ADR 0005 — Virtual input session for background UI certification

- Status: Accepted for the #85 virtual-session tooling; amended 2026-12-08 (FAST-135, the
  away run keeps ten real-cursor rounds and the hidden Settings gate/old-build REG-154
  confirmation leave it; the hidden gate and soak are proved from stored verdicts)
- Date: 2026-12-04 (amended 2026-12-08)
- Ticket: #85
- Related: [ADR 0003](0003-focus-safety.md), [ADR 0004](0004-data-root-isolation.md)

## Context

Glance's UI regressions (hover, first-click routing, Settings key/activation, click-through views)
were certified with real HID input. Real input needs the user to stay away, moves the cursor, and
cannot run while the user is on a call. A prototype (`tools/vsession/prototype/`,
`prototype/EVIDENCE.md`) proved the core idea on the user's Mac: an injected dylib gives a test
build its own cursor/keyboard/focus, WindowServer's routing is emulated in-process, and windows
are hidden below the wallpaper. It routed 2,624/2,624 oracle decisions and caught REG-027/REG-076.

## Decision

Rebuild the prototype in-repo as four separable pieces:

1. **A pure routing model** (`dylib/src/vp_route.c`) with inputs (point, candidate windows, WS
   answer, focus state) and a decision. No AppKit or SkyLight; fixtures encode every measured rule
   (on-screen filter, mouse acceptance, half-open top-left containment, 4 pt resize band, intended
   level from the hidden side table, same-level ties). It runs in unit tests on Linux and macOS.
2. **A modular dylib** that only adapts the real system to that model: event filter/dequeue
   (including the private twin used by menu loops), routing adapters, virtual focus with the
   macOS 14+ cooperative activation model, tracking, hidden levels, monitors, commands, capture,
   structured logs, private-API manifest and preflight.
3. **`vsessionctl`**, a Swift CLI that starts/stops a test build with temp HOME + GLANCE_DATA_DIR,
   refuses production identities, posts tagged events, captures, observes WindowServer/AX and
   invokes the status-menu action without a visible menu.
4. **A typed scenario runner** in Swift. Chosen over Rust because the driver, AX/WindowServer
   observers and AppKit event construction are all one Apple toolchain with no new dependencies;
   the part where subtle correctness matters (routing) is C with Linux unit tests, and scenarios
   are typed enums/structs with black-box observers (WindowServer geometry, in-process
   accessibility values, config files, own-window captures) rather than product-log greps.

Preflight is a gate, not a warning: it verifies every private symbol/selector/encoding/ivar and
the live wallpaper stack, then runs a routing self-test and a hidden-leak check. Any mismatch
fails the session closed.

While the user is present: hidden mode only, never create/reconfigure displays, never touch
Discord, exact own PIDs only. Visible-mode oracle and real-cursor calibration need an explicitly
approved away window.

## Consequences

- A scenario can run behind the user's frontmost app; WindowServer focus stays put and the real
  cursor never moves. The app's own windows are invisible below the wallpaper and preflight proves
  WindowServer cannot route to them.
- REG-027 and REG-076 can be discriminated against their buggy canaries in hidden mode; the
  REG-069 activation class is discriminated with a binary-mutated scratch copy that uses the old
  cooperative `activate` selector.
- Mouse acceptance is measured, not assumed: WindowServer tags `0x200` ignore / `0x400` accept /
  neither per-pixel; the per-pixel sample falls back to the app's own view cache when the
  WindowServer image is nil for a below-wallpaper window, and fails the route if neither source is
  measurable. The old "ambiguous tag bits" note is superseded.
- The notch→gear click is certified in hidden mode (REG-157 occlusion override); Settings also
  opens through the real status-menu path. The hidden tier includes the scroll, Shelf ⌘V
  emulation, ten-run soak and release gate; visible fidelity and real-cursor calibration are
  mandatory in the away bundle for a final release and require an explicit user-approved
`--user-approved-away` token; they are never auto-started, not claimed by this hidden-mode ADR.
- FAST-135 (user approval 2026-12-08): the away run keeps **ten** real-cursor rounds, all
  passing. The old-build REG-154 confirmation and the duplicate hidden Settings gate leave the
  away run; the hidden gate and ten-run soak are proved from stored verdicts by
  `glance-gate proved`, and `--final --visible-only` still runs the visible Settings memory
  stage. The fallback `vsession-away-bundle.sh` keeps working for re-recording.
- No harness script launches, activates or focuses a user app. A run records the front app that
  is already present as its baseline and per-scenario checks fail if it changes; the old idle
  loop that activated Discord is forbidden and guarded by REG-170. The only permitted launch is
  the exact .dev test build under test.
- Drag/drop and the real Carbon registration remain real-tier-only; hidden mode exercises the
  in-process interpose but must not claim the user's real chord.
