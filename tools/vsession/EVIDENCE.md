# Virtual input session — rebuilt evidence (2026-12-04)

Mac: macOS 27.2.1 (26B131), arm64, 1800×1169 pt main display. All runs hidden; `focusprobe`
before and after every matrix showed `front=Discord(7015)`. Test builds only; no display
configuration, no real cursor/keyboard input, exact own PIDs only.

Final matrix (raw output: `evidence/matrix3-final-gear-2026-12-04.txt`):

| Run | App | Result |
|---|---|---|
| hidden-flow (hover→gear) | t84 fixed (`com.heyimteee.glance.dev`) | **14/14 PASS** (3×) |
| reg027 (hover→gear) | t84 fixed | **6/6 PASS** (3×) |
| reg027 | canary027 (`REG-027`) | **5 pass / 1 FAIL** (`hover_opens_with_settings_behind_another_app`) — expected |
| reg076 (hover→gear) | t84 fixed | **4/4 PASS** (3×) |
| reg076 | e2e-pre076 (`REG-076`) | **3 pass / 1 FAIL** (`routed_click_changes_toggle`) — expected |
| menu→Settings (status item + routed click) | t84 fixed | **6/6 PASS** (3×) |
| activation (hover→gear) | t84 fixed, `GLANCE_SETTINGS_ACTIVATION_DEBUG=immediate` | **5/5 PASS** (3×) |
| activation | selector-patched scratch copy | **3 pass / 2 FAIL** (`settings_activation_grants_active`, `settings_becomes_key`) — expected |
| chain hidden-flow→reg027→reg076→menu-settings | one session | **30/30 PASS** (3×) |
| preflight | t84 fixed | **2/2 PASS** (manifest, hooks, wallpaper, hidden-leak, routing self-test) |

Canary app:

- `GlanceActivationCanary.app`, bundle id `com.heyimteee.glance.dev.actcanary`
- binary selector patch: `activateIgnoringOtherApps:` → `activate` (2 references)
- binary sha256 `02237474cdb55c8a575542265badf46c22febb505f4311f314b9f1377e0a22ed`
- Info.plist sha256 `f63a1b350cb568b58f2107ac1c52eb44f406daec9905aa347c09f6ea58affd26`

Hidden flow checks (14): hover expands the notch; expanded notch is unroutable by WindowServer and
strictly below the lowest full-screen wallpaper; the app-owned status item is AX-pressed and a routed click on `Settings…` opens Settings; Settings is
unroutable/below wallpaper; the routed click on Auto-Switch Display persists (AX 1→0 and
`config.toml auto_switch_display=false`); the sidebar row is present and Settings stays key; Tab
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

Root cause (bisect + prototype side-by-side)
- Prototype (same t84 binary): `frame=680x220`, `regions=[[20,0,660,190]]`; gear click lands.
- Rebuild before fix: `frame=680x220`, `regions=[[214.9,0,465,43]]`; gear dead. Main thread was 749/773 samples waiting, so not starvation.
- Independent feature bisect (all / minus VLOG, VFOCUS, VTRACK, VMONITORS, VSTATUS, VROUTE, VENFORCE, VORDERHOOK, VCAPTURE, VMANIFEST) all published the compact region; `VMONITORS=0` did not hover. No single module caused it.
- Independent bisect after adding real feature switches: all, `VLOG=0`, `VFOCUS=0`, `VTRACK=0`,
  `VSTATUS=0`, `VROUTE=0`, `VENFORCE=0`, `VORDERHOOK=0`, `VCAPTURE=0`, `VMANIFEST=0` all publish
  `regions=[[20,0,660,190]]` after the 5 s settle; only `VMONITORS=0` has no hover. Main-thread
  sampling: 749/773 samples waiting in both prototype and rebuild, so not starvation.
- **Cause 1 (timing/state):** the app had not yet made its post-launch GPU-release/prewarm transition. Hovering immediately (our scenarios) gives compact Rune regions; waiting 5 s (prototype scripts waited 6 s) gives `regions=[[20,0,660,190]]` with prewarm logged in `hover.log`. Scenarios now settle 4.5 s before first hover.
- **Cause 2 (rebuild regression):** after the region was expanded, our tracking emulation ran enter/exit on mouseDown/Up; Rune flipped `ignore=true` and the Settings click was dropped. Tracking now updates on cursor motion only. A routed gear click opens Settings (verified).
- Prototype reg027-after-hidden-flow failure is the same timing/state class: the app was not back in the released/prewarmed state when the next scenario began. The chain resets and settles before each scenario and passes 30/30 ×3.
- Fidelity guard `scripts/vsession-fidelity.sh` (REG-156) compares Rune regions, hover decision sequence and window geometry with all vs minimal hooks after the settle: **PASS**.
- Activation canary: fixed 5/5; selector-patched copy 3/5 (activation/key checks fail).

Visible oracle, real-cursor calibration, 100-run soak, drag/drop, global hotkeys and hidden-mode
perf/memory remain away-window work.Visible oracle, real-cursor calibration, 100-run soak, drag/drop, global hotkeys and hidden-mode
perf/memory remain away-window work.
