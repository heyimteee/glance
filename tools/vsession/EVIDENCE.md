# Virtual input session — rebuilt evidence (2026-12-04)

Mac: macOS 27.2.1 (26B131), arm64, 1800×1169 pt main display. All runs hidden; `focusprobe`
before and after every matrix showed `front=Discord(7015)`. Test builds only; no display
configuration, no real cursor/keyboard input, exact own PIDs only.

Final matrix (raw output: `evidence/final-matrix-2026-12-04.txt`):

| Run | App | Result |
|---|---|---|
| hidden-flow | t84 fixed (`com.heyimteee.glance.dev`) | **13/13 PASS** |
| reg027 | t84 fixed | **6/6 PASS** |
| reg027 | canary027 (`REG-027`) | **5 pass / 1 FAIL** (`hover_opens_with_settings_behind_another_app`) — expected |
| reg076 | t84 fixed | **3/3 PASS** |
| reg076 | e2e-pre076 (`REG-076`) | **2 pass / 1 FAIL** (`routed_click_changes_toggle`) — expected |
| menu→Settings | t84 fixed | **4/4 PASS** |
| activation | t84 fixed, `GLANCE_SETTINGS_ACTIVATION_DEBUG=immediate` | **5/5 PASS** |
| activation | selector-patched scratch copy | **3 pass / 2 FAIL** (`settings_activation_grants_active`, `settings_becomes_key`) — expected |
| preflight | t84 fixed | **2/2 PASS** (manifest, hooks, wallpaper, hidden-leak, routing self-test) |

Canary app:

- `GlanceActivationCanary.app`, bundle id `com.heyimteee.glance.dev.actcanary`
- binary selector patch: `activateIgnoringOtherApps:` → `activate` (2 references)
- binary sha256 `02237474cdb55c8a575542265badf46c22febb505f4311f314b9f1377e0a22ed`
- Info.plist sha256 `f63a1b350cb568b58f2107ac1c52eb44f406daec9905aa347c09f6ea58affd26`

Hidden flow checks (13): hover expands the notch; expanded notch is unroutable by WindowServer and
strictly below the lowest full-screen wallpaper; the status-menu action opens Settings; Settings is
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
   hidden-leak check proves WindowServer cannot route to them. Hidden level = `base + 8 + rank`.
2. `SLSGetWindowTags` 0x200/0x400 are diagnostic only: 0x200 appears on accepting windows and
   0x400 changes with hover/animation. Acceptance uses AppKit `ignoresMouseEvents` (opaque) and
   rendered pixel alpha (non-opaque).
3. The AX server returns no windows for a below-wallpaper Settings window of a background app; the
   scenario runner observes accessibility values through the app's own view tree (`vp_ax`) and
   the config file.
4. The status menu must not be popped up. `vp_status` captures the app's `NSStatusItem` and invokes
   the same `NSMenuItem` action in-process; no system menu is shown.

Known gap: the t84 notch hover standby collapses ~150 ms after the pointer stops, before the gear
has an opaque rendered pixel, so the gear click could not be certified as a user-path click in
hidden mode. Settings is opened through the status-menu action; hover itself is certified. The
gear click, visible-mode oracle, real-cursor calibration, 100-run soak, drag/drop, global hotkeys
and hidden-mode perf/memory are deferred to an away window.
