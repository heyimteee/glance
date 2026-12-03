# Virtual input session — rebuilt evidence (2026-12-04)

Mac: macOS 27.2.1 (26B131), arm64, 1800×1169 pt main display. All runs hidden; `focusprobe`
before and after every matrix showed `front=Discord(7015)`. Test builds only; no display
configuration, no real cursor/keyboard input, exact own PIDs only.

Final matrix (raw output: `evidence/matrix3-final-2026-12-04.txt`):

| Run | App | Result |
|---|---|---|
| hidden-flow | t84 fixed (`com.heyimteee.glance.dev`) | **14/14 PASS** (3×) |
| reg027 | t84 fixed | **7/7 PASS** (3×) |
| reg027 | canary027 (`REG-027`) | **6 pass / 1 FAIL** (`hover_opens_with_settings_behind_another_app`) — expected |
| reg076 | t84 fixed | **5/5 PASS** (3×) |
| reg076 | e2e-pre076 (`REG-076`) | **4 pass / 1 FAIL** (`routed_click_changes_toggle`) — expected |
| menu→Settings | t84 fixed | **6/6 PASS** (3×) |
| activation | t84 fixed, `GLANCE_SETTINGS_ACTIVATION_DEBUG=immediate` | **6/6 PASS** (3×) |
| activation | selector-patched scratch copy | **4 pass / 2 FAIL** (`settings_activation_grants_active`, `settings_becomes_key`) — expected |
| chain hidden-flow→reg027→reg076→menu-settings | one session | **32/32 PASS** (3×) |
| preflight | t84 fixed | **2/2 PASS** (manifest, hooks, wallpaper, hidden-leak, routing self-test) |

Canary app:

- `GlanceActivationCanary.app`, bundle id `com.heyimteee.glance.dev.actcanary`
- binary selector patch: `activateIgnoringOtherApps:` → `activate` (2 references)
- binary sha256 `02237474cdb55c8a575542265badf46c22febb505f4311f314b9f1377e0a22ed`
- Info.plist sha256 `f63a1b350cb568b58f2107ac1c52eb44f406daec9905aa347c09f6ea58affd26`

Hidden flow checks (14): hover expands the notch; expanded notch is unroutable by WindowServer and
strictly below the lowest full-screen wallpaper; the app-owned status item is AX-pressed and a routed click on `Settings…` opens Settings; Settings is
unroutable/below wallpaper; the routed click on Auto-Switch Display persists (AX 1→0 and
`config.toml auto_switch_display=false`); sidebar hover reaches `GlanceSettingsSidebarRow`; Tab
moves focus to `NSPopUpButton`; the hidden Settings window is captured (12 windows, Settings
coverage 1.00); Esc closes it; hover works again.

Input smoke (same build, hidden): `rightclick` at the Settings content, `scroll` at the sidebar,
`type abc` and `key 48` all posted with `real_cursor_moved=false`; Settings stayed open and key;
12 own-window captures were written; session stopped; `focusprobe` still Discord.

Measurements that changed the rebuild semantics (recorded because they contradicted the first
prototype's assumptions):

1. A hidden probe at every level `kCGMinimumWindowLevel + 0…17` is absent from
   `CGWindowListCopyWindowInfo(.optionOnScreenOnly)` for a background app. Hidden candidates
   therefore come from the app's visible windows, not the WS on-screen list; preflight's
   hidden-leak check proves WindowServer cannot route to them. Hidden level = `base + rank`.
2. `SLSGetWindowTags` 0x200/0x400 are diagnostic only: 0x200 appears on accepting windows and
   0x400 changes with hover/animation. Acceptance uses AppKit `ignoresMouseEvents` (opaque) and
   rendered pixel alpha (non-opaque).
3. The AX server returns no windows for a below-wallpaper Settings window of a background app; the
   scenario runner observes accessibility values through the app's own view tree (`vp_ax`) and
   the config file.
4. The status menu must not be popped up. `vp_status` captures the app's `NSStatusItem` and invokes
   the same `NSMenuItem` action in-process; no system menu is shown.

Gear diagnosis (prototype vs rebuild, same t84 binary, same hidden sequence), with
`RUNE_OVERLAY_TRACE_INPUT=1`:
- Prototype: `frame=680x220`, `regions=[[20.0, 0.0, 660.0, 190.0]]` (expanded hit region); the
  gear at local x≈586 is inside, so Rune keeps `ignore=false` and the routed click lands.
- Rebuild: visual `frame=680x220`, but `regions=[[214.94531, 0.0, 465.0547, 43.3125]]` (compact
  band). At local x≈512/586 Rune flips `ignore=true`; the click is routed global and the gear is
  dead. `hover.log` shows expanded; the window frame is expanded; only the Rune hit region is
  stale.
- The same binary with the prototype publishes the expanded region, so this is a **rebuild-side
  regression in the expanded-region/event path**, not a proven Glance bug. The gear click is
  deferred; scenarios use the real status-item → routed menu-item click path (AX-press the
  system-hosted menu extra, inject a click on `Settings…`), which passes the canaries.
- Activation canary construction: `build-activation-canary.sh` copies `Glance.app`, replaces the
  Objective-C selector string `activateIgnoringOtherApps:` with `activate` in the **copied
  binary** (2 references), changes the bundle id to `.actcanary`, and re-signs ad-hoc. The app
  executes its own old code path; there is no runtime hook or skipped product code. Fixed PASS
  6/6; canary FAILs `settings_activation_grants_active` and `settings_becomes_key` (4/6).

Visible oracle, real-cursor calibration, 100-run soak, drag/drop, global hotkeys and hidden-mode
perf/memory remain away-window work.
