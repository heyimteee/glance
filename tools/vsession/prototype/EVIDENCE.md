# Glance virtual input session — evidence log (2026-12-04)

Goal: run Glance test builds fully in the background on the user's Mac — no real cursor/keyboard/focus use, nothing
visible, reliable enough to certify (catches real bugs, never hides them). Own code only; test builds only.

## Components (e2e-eval/)
- `vpointer.m` → `vpointer.dylib`, loaded ONLY into ad-hoc `.dev` test builds via DYLD_INSERT_LIBRARIES (never via
  SIP-protected launchers like nohup/env — they strip DYLD_*). Features (env-gated):
  - Virtual cursor: +[NSEvent mouseLocation]/+pressedMouseButtons answer from the driver's events; untagged (real)
    mouse AND key events are dropped → the user can't disturb a run, a run can't take the user's input.
  - Global-monitor feeding: captures addGlobalMonitor handlers by token; events WindowServer would send to another
    app are fed to them (how the dormant notch wakes in real use).
  - In-process routing for RAW events (`VDRIVE_RAW=1`): WindowServer's answer for other apps (SLSFindWindowAndOwner)
    + our windows: WS on-screen list, WS mouse tag bits (0x200 ignore / 0x400 accept / neither = per-pixel alpha),
    intended AppKit level, pixel-row containment in WS top-left space (half-open), 4 pt resize band for resizable
    windows. Routed events are RE-POSTED to self as window-addressed events (NSEvent→CGEvent + window fields +
    CGEventSetWindowLocation) so AppKit builds the real NSEvent (currentEvent/monitors/views consistent).
  - Virtual focus (GLANCE_VFOCUS): activate/isActive/keyWindow/mainWindow/makeKey*/orderOut virtualised with the
    same AppKit callbacks+notifications; tagged key events dispatched to the virtual key window (key equivalents
    first). WindowServer focus never moves (Discord stayed frontmost in every run).
  - Tracking areas (GLANCE_VTRACK): enter/exit/moved emulated from the virtual cursor with option semantics and
    routing; updateTrackingAreas called per the public contract (first entry + geometry change).
  - Hidden mode (GLANCE_VHIDDEN): WS levels below the desktop, order preserved, by swapping `_level` (int @40) only
    inside AppKit's private push funnels (_applyWindowLevelWithTagUpdateNeeded:, _reallyDoOrderWindow:,
    _reallyDoOrderWindowAboveOrBelow:, _doOrderWindow:) — hidden level travels in AppKit's own transaction (no race,
    no flash); hooks install only if the measured type encodings match. Safety-net enforcer logs any miss.
  - Command FIFO: capture (own-window WS capture, no Screen Recording needed, works hidden), alpha, level, hide,
    state, stats, resign/activate.
- `vdrive.swift`: driver (move/down/up/click/key; RAW mode; route probe). Never moves the real cursor; posts to the
  test pid only.
- `vsession.zsh`: start/stop/cmd; refuses /Applications and the production bundle id; isolated data root.

## Proven (Mac, Discord frontmost throughout, real cursor never moved)
- Visible mode: hover→expand→gear→Settings; toggle saved; Tab/Shift-Tab/Esc; sidebar hover enter/exit.
- Routing oracle (visible mode): 2,649/2,649 decisions = WindowServer (dormant, hover, expanded, Settings active,
  resigned) after fixes: on-screen filter; WS tag bits; no per-pixel where WS doesn't; top-edge row; resize band.
- Hidden mode flow 10/10 (hover, gear, Settings, toggle persisted, sidebar hover, Tab, capture, Esc, re-hover) with
  every test window below the desktop and visible_hits=0 (WS never gives a test-window point to the test app).
- Settings captured pixel-exact while hidden (no permission).
- Click path fidelity: REG-076 (invisible view) caught (0/6 toggles); REG-154 (dropped mouseDown forwarders) does
  NOT reproduce with real-equivalent delivery, and the 2 Dec real-HID run passed it without the fix → very likely
  an in-process-harness artefact (confirm with one real-cursor click on 453e07b).

- VISIBILITY (user-verified 01:12/01:12:50 runs, "safe, nothing opened"): hidden levels must be BELOW THE WALLPAPER,
  not below the classic desktop level. macOS 27 stack: Wallpaper windows -2147483624/-2147483625, WS backdrop
  -2147483626, desktop level -2147483623. Hidden levels now kCGMinimumWindowLevel(-2147483643)+rank. The earlier
  "visible_hits" check measured ROUTING, not DRAWING — the user saw the notch twice and Settings once at the old
  levels. Visibility check = every test window strictly below the lowest full-screen wallpaper layer.

## Failures that taught something
- Raw CGEvent + CGEventSetWindowLocation: locationInWindow = screen point → must build via NSEvent.
- AppKit never calls updateTrackingAreas for a window the real cursor never entered (control app: 0 calls; private
  activation/dirty hooks don't trigger it) → contract-based emulation.
- Alpha 0 hides windows but WS skips them for routing AND captures come out blank → rejected.
- Direct SLSSetWindowLevel loses to AppKit's later transaction → moved into AppKit's own funnels.
- NSStatusBarWindow window numbers ≥ 2^32: status items are hosted by the system → cannot be hidden/clicked
  in-process.
- INCIDENT: CGVirtualDisplay on the single-display Mac became the main display (mirroring), re-laid-out the user's
  windows, resized Discord (one Discord overlay window did not recover). Never again while the user is present.

## Open
- Status menu (system-hosted status item) path; canaries (hover-bug builds + mutation patches); calibration vs real
  cursor (needs an away window); public-API fallbacks; integration into the repo/gates.
