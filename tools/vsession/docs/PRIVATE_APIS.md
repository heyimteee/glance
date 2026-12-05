# Private API manifest — virtual input session

This file is the human-readable twin of `dylib/src/vp_manifest.m`. `preflight` verifies every
entry at session start and fails the run on any mismatch; it never silently degrades. Measured on
macOS 27.2.1 (26B131), arm64, on 2026-12-04. Update this file with the measurement whenever a hook
is changed.

## SkyLight functions (`/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight`)

| Symbol | Signature | Use |
|---|---|---|
| `SLSMainConnectionID` | `int32_t(void)` | connection id for the calls below |
| `SLSFindWindowAndOwner` | `int32_t(int32 cid, int32, int32, int32, CGPoint *in, CGPoint *out, uint32_t *wid, int32 *owner)` | WindowServer hit test for the point (z-order, shape, ignores) |
| `SLSConnectionGetPID` | `int32_t(int32 owner, pid_t *pid)` | owner process of the WS answer |
| `SLSGetWindowTags` | `int32_t(int32 cid, uint32 wid, uint64_t tags[2], int32 count)` | routing: 0x200 ignore / 0x400 accept; neither = per-pixel (see tag note) |
| `SLSSetWindowLevel` | `int32_t(int32 cid, uint32 wid, int32 level)` | hidden level, also via AppKit funnels |
| `SLSGetWindowLevel` | `int32_t(int32 cid, uint32 wid, int32 *level)` | verify hidden level |

`CGEventSetWindowLocation` (CoreGraphics, private): `void(CGEventRef, CGPoint)` sets the
window-local point on a re-posted event.

## AppKit selectors and measured type encodings

| Selector | Measured encoding | Hook |
|---|---|---|
| `-[NSApplication nextEventMatchingMask:untilDate:inMode:dequeue:]` | `@44@0:8Q16@24@32B40` | event filter |
| `-[NSApplication _nextEventMatchingEventMask:untilDate:inMode:dequeue:]` | same | private twin used by menu/tracking loops |
| `-[NSWindow _applyWindowLevelWithTagUpdateNeeded:]` | `v20@0:8B16` | hidden level in AppKit's transaction |
| `-[NSWindow _reallyDoOrderWindow:]` | `v24@0:8@16` | hidden level in AppKit's transaction |
| `-[NSWindow _reallyDoOrderWindowAboveOrBelow:]` | `v24@0:8@16` | hidden level in AppKit's transaction |
| `-[NSWindow _doOrderWindow:]` | `v24@0:8@16` | hidden level in AppKit's transaction |
| `-[NSWindow orderWindow:relativeTo:]` | `v32@0:8q16q24` | pre-order hidden level + enforce |
| `-[NSApplication activate]` | `v16@0:8` | cooperative activation model |
| `-[NSApplication activateIgnoringOtherApps:]` | `v20@0:8B16` | force (YES) / cooperative (NO) |
| `-[NSApplication yieldActivationToApplication:]` | `v24@0:8@16` | model focus handoff |
| `-[NSApplication deactivate]` | `v16@0:8` | virtual resign |
| `-[NSRunningApplication activateWithOptions:]` | `B24@0:8Q16` | cooperative; ignoring option has no effect on 14+ |
| `-[NSRunningApplication activateFromApplication:options:]` | `B32@0:8@16Q24` | cooperative / modelled handoff |
| `-[NSWindow makeKeyWindow]` | `v16@0:8` | declined unless active or nonactivating panel |
| `-[NSWindow makeKeyAndOrderFront:]` | `v24@0:8@16` | same |
| `-[NSWindow orderFrontRegardless]` | `v16@0:8` | observed only |
| `+[NSEvent mouseLocation]` | `{CGPoint=dd}16@0:8` | virtual cursor |
| `+[NSEvent pressedMouseButtons]` | `Q16@0:8` | virtual buttons |
| `+[NSEvent addGlobalMonitorForEventsMatchingMask:handler:]` | `@32@0:8Q16@?24` | capture handlers |
| `+[NSEvent removeMonitor:]` | `v24@0:8@16` | capture handlers |

## Instance variable

| Ivar | Type | Offset | Why |
|---|---|---|---|
| `NSWindow._level` | `i` | 40 | The hidden level is swapped here only while AppKit is pushing the level in its own transaction. A different type/offset is a hard preflight failure. |

## Tag bits (diagnostic)

`SLSGetWindowTags` was measured with a hidden probe window while toggling
`NSWindow.ignoresMouseEvents`. The bits are **not** a stable ignore switch on macOS 27: `0x200`
appears on windows that accept the mouse, and `0x400` changes with hover/animation state. The
session therefore decides acceptance from AppKit's `ignoresMouseEvents` (opaque windows) and the
rendered pixel alpha (non-opaque windows), and keeps the tag bits in logs only. The prototype's
original 0x200/0x400 rule is preserved in the pure model as an input mode, but the adapter no
longer feeds contradictory bits into it.

## Wallpaper / hidden-level layout

Recorded stack (`dylib/tests/fixtures/windowserver-stack-2026-12-04.json`):

| Window | Layer |
|---|---|
| WindowManager Wallpaper | -2147483624 |
| Wallpaper | -2147483625 |
| Window Server backdrop | -2147483626 |
| `kCGDesktopWindowLevelKey` | -2147483623 |
| `kCGMinimumWindowLevelKey` (base) | -2147483643 |

Hidden level = `base + rank` (prototype semantics). A hidden probe at every level from `base`
through `base+17` is absent from `CGWindowListCopyWindowInfo(.optionOnScreenOnly)` for a background
app, so the WindowServer on-screen list is not usable for hidden candidates; hidden mode keeps
opaque Settings windows and the on-screen Rune panel instead. Every rank used by the session
(0…7) is strictly below the lowest wallpaper layer. Preflight re-measures the live stack and fails if:

- the lowest full-screen wallpaper layer is missing or not above `base+rank`;
- any visible test window is at/above that layer;
- no hidden level collides with the wallpaper/backdrop stack;
- WindowServer hands any sampled point over a test window to the test process (hidden leak);
- the routing self-test (higher level, same-level tie, transparent pixel, top row) disagrees.

## Semantics deliberately preserved from the prototype

- Real (untagged) mouse/key events are dropped; tagged events are the only input.
- Raw events are routed in-process and re-posted as window-addressed `NSEvent`s so AppKit's
  currentEvent/monitors/views all see a real event.
- Global-monitor handlers receive events that route to another app, exactly as macOS does.
- Virtual focus posts the same AppKit notifications in the same order; WindowServer focus never
  moves.
- Hidden mode swaps `_level` only inside AppKit's private push funnels and enforces at run-loop
  boundaries.
- Tracking areas are emulated from the virtual cursor with AppKit option semantics; key-window
  areas stay live for a nonactivating panel even while the app is inactive.
