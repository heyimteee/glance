# Virtual input session — REG-157 hidden-mode occlusion (2026-12-04)

> Raw run evidence cited below was moved out of the repository by #142. Names are relative to
> `tools/vsession/evidence/` as committed at `c9d1ea5`; the live evidence root and recovery are
> documented in [`docs/evidence.md`](../../docs/evidence.md). The small red proofs are kept at
> [`docs/red-proof/`](../../docs/red-proof/).

Mac: macOS 27.2.1 (26B131), 1800×1169 pt. Hidden only; all runs with the t84 fixed binary and all
session features on (REG-156 fidelity guard PASS). Discord remained frontmost; no real input.

## Finding

The cold first-hover stall is a **hidden-mode harness artifact, not a Glance product bug**.

Hidden mode lowers the Rune panel below the wallpaper (`layer -2147483642`, wallpaper
`-2147483626`). AppKit therefore answers `occlusionState=0` (not visible). Rune's draw gate stops
after the show fade, so the grow spring freezes: the window frame is 680×220 while the regions stay
compact/early-spring, the panel is blank, and a click at the gear falls through. A visible session
has the panel above the wallpaper, so it is not occluded and the same spring completes.

## Decisive experiment (no product change)

- `GLANCE_VOCCLUSION=0` (real AppKit state): `occlusion=0`; regions freeze at
  `[[220.06,0,459.94,39.46]]` / `[[145.98,0,534.02,95.20]]`; `gear-click-right-after-wake`
  **2/4, 2/4, 2/4** (fails `rune_regions_expanded_after_wake` and
  `gear_opens_settings_right_after_wake`).
- `GLANCE_VOCCLUSION=1` (override only the reported state): `occlusion=1`; the spring runs
  `[[145.98,...]]` at 570 ms → `[[20.0,0,660.0,190.0]]` at 1.47 s; the gear is drawn by 1000 ms;
  `gear-click-right-after-wake` **6/6**, Settings opens 3/3.
- Same binary, same hidden level, same virtual cursor; only the AppKit occlusion answer changes.
  Minimal-hook mode (`VSTATUS/VCAPTURE/VLOG/VROUTE=0`; focus/tracking stay on) with the real occlusion
  (`GLANCE_VOCCLUSION=0`) still shows the compact stall (5/5), so the other dylib hooks are not
  the cause; the REG-156 fidelity guard with the override on passes all-vs-minimal.

## (1) Trigger windows (override off; 10 trials per trigger)

- First hover immediately after launch: frame reaches 680×220 at **585 / 600 / 616 ms**
  (min/median/max); regions never reach the expanded band within **3.2 s** in 10/10; an 8 s probe
  was still compact. The vulnerable window is the first hover before the startup prewarm (~4 s);
  hover at 0/0.5/1/1.5/2 s → compact; 2.5/3/3.5 s → intermediate; 4/5 s → full.
- First hover at 2 s: frame 598–612 ms, regions never full within 2.5 s (10/10).
- First hover at 6 s (deep-dormant timeout 1 s): full at 598–615 ms; frame-to-expanded-region
  window **0.12–0.19 ms** (10/10).
- Warm expand → Settings close / Esc / pointer-leave / deep-dormant re-hover: **0 ms** (10/10
  each; regions stay expanded).
- The trigger is the first hover before the launch prewarm, not deep dormant or Settings.

## (2) Is the gear visible?

Own-window captures (window 114591):
- Override off: `docs/red-proof/reg157/panel-100ms.png`, `panel-500ms.png`, `panel-1000ms.png`,
  `panel-3000ms.png` — the same empty 680×220 black panel; coverage **0.0576 / 0.0586**, luminance
  **0.007 / 0.002** (64×64 sample). No header, gear or body drawn.
- Override on: `docs/red-proof/reg157/occl-on-100ms.png`, `occl-on-500ms.png`, `occl-on-1000ms.png`,
  `occl-on-3000ms.png` — the growing panel; **1000 ms and 3000 ms show the full header, gear,
  battery, Now Playing and Up Next**. (The override run captures via `view_cache`; the stalled run
  via `windowserver`.)

## (3) Routing

At `(1146,26)` during the stall: WindowServer answer wid 107238, pid 7015 (**Discord**), layer 24;
the compact region ends at x=459.94, so a real click at the expected gear falls through. With the
override the gear is drawn and the injected routed click opens Settings (scenario PASS). The
hidden panel remains below the wallpaper, so the WindowServer-level target is not the product
target; a product-visible panel sits above the app underneath.

## (4) Virtual session or real cursor?

The cursor source is irrelevant. Rune publishes regions only from the draw path:
`overlay/draw.rs:424` "Publish the geometry just rendered, never a layout cached from the preceding
frame" → `publish_regions`; `overlay/input.rs:370-388` → `panel.set_regions(rt.hit_regions())`;
`platform/macos/pointer.rs:248-250` sets the regions and `observe()` flips
`ignoresMouseEvents` from `hit(x,y)`. The draw gate reads the panel's `occlusionState`
(`platform/macos/surface.rs:170,268-270`; `presence.rs` `draws_occluded`; `draw.rs:107`). Glance
`machine.rs` `expand()` (~2188-2200) sends `ResizeOverlay`, `SetOverlayInput(Regions)` and
`ShowOverlay`; `main.rs:1552` applies the resize. Only `notch_shell.rs:1558-1562` marks the
silhouette `.hit()`. A real cursor would hit the same stale regions because the publish is tied to
the draw, not the cursor.

## (5) Seam / test status

No failing Glance-core/Rune headless test exists because the product renderer is correct:
`crates/glance-ui/tests/notch_shell.rs:225-226` expands and asserts the full `[20,0,660,190]` region
after the spring and passes. The failing seam is the harness window level/occlusion; the guard is
`gear-click-right-after-wake` (6/6 default; the override-off negative fails both target checks 3/3).

## Fix / guard

`vp_hidden.m` now overrides `occlusionState` for hidden sessions (`GLANCE_VOCCLUSION=0` reproduces).
The blanket 4.5 s settle is removed; scenarios wait only for the grow spring a real user sees
(≤2 s) before the gear click. With the override: hidden-flow **17/17**, reg027 **8/8**, reg076
**6/6**, menu-settings **9/9**, activation **7/7**; the chain hidden→reg027→reg076→menu
**40/40**; REG-157 positive **6/6** and override-off negative **3/3 ×3**. `scripts/vsession-mac-gate.sh` PASS; raw gate log
`gate-reg157-2026-12-04.txt`, chain `chain-30-2026-12-04.txt`. This is a harness
fidelity fix, not a product change; v1.3.3 is not blocked.

## Earlier accepted evidence

Activation canary: copied app binary selector string `activateIgnoringOtherApps:` → `activate`
(2 references), bundle id changed, re-signed; fixed PASS, canary FAIL. REG-155/REG-156 remain.

## (A) Fidelity guard redesign — visible reference (2026-12-04)

The old guard compared hidden-full vs hidden-minimal; both shared the hidden level, so it passed
while the spring was frozen. New guard: `scripts/vsession-fidelity.py` (visible minimal reference
vs hidden full candidate) compares decisions, regions, geometry and timing. Explicit
`--user-approved-away` is the gate; `HIDIdleTime` is only the input-reset baseline. The away run
invokes the hidden half in preparation and the visible half after the user leaves. Hidden all-vs-minimal is now
`scripts/vsession-hidden-consistency.sh` and is explicitly **not** called fidelity. The gate
reports `PASS (hidden tier; visible fidelity pending an away window)`.

Hidden timing with the override (wake trace + pacing, 3 trials): first frame/content 106–109 ms,
shell settle 476–481 ms, ~96–103 fps presents (p50 ~9 ms); the earlier 1.47 s was full-region
polling, not first content. The visible reference must confirm the spring/region timing. If it is
materially faster, timing-sensitive assertions are declared hidden-out-of-scope and remain in the
visible/real tier; hidden keeps functional parity. Raw: `hidden-timing-2026-12-04.txt`.

## (B) Phase B hidden-safe coverage / tier map

- **Scroll:** `settings-scroll` is in the gate. The Memory pane overflows **115 pt** at the
  default 720×500 window; the routed wheel event hits the page shell and its clip offset changes
  **0→4 pt**. Fixed **9/9 ×3** (7 checks + 2 safety); the REG-076 placeholder-canary fails
  `page_scroll_moves_page` **8/9 ×3**. The could-not-move result is gone (the `NSEvent` is
  delivered to the routed window; postToPid lost the scroll window number).
- **Right-click/context menu:** Settings and the notch have no right-click handler; the Shelf
  tile has a Rune `PopupMenu` on secondary press. A seeded Shelf item's right-click reaches the
  panel (`buttons=2`) but does not open the popup or change the item. Real-tier-only; the nuance
  and citations are in `TIERS.md`.
- **Text input/IME:** no editable surface in the notch or Settings (labels are `NSTextField`
  labels); the only text path is the `Cmd+V` Shelf paste. Not applicable.
- **Drag/drop:** in-app drag starts an `NSDraggingSession`; Finder→Shelf belongs to Finder's
  process. Both are real-tier-only (`crates/glance-macos/src/drop.rs` is the receiver).
- **Global hotkey:** faithful hidden emulation. `vp_hotkey.m` interposes
  `RegisterEventHotKey`/`UnregisterEventHotKey` (never calls real Carbon), records target/id, and
  delivers `kEventHotKeyPressed/Released` for a tagged matching key; a private pasteboard stages
  the Shelf item. Fixed **8/8 ×3** (6 checks + 2 safety); leak canary **7/8 ×3**
  (`hotkey_released_after_reset` fails, REG-047 class); not-registered canary **6/8 ×3**. Real
  Carbon registration remains real-tier.

## (C) 100-run hidden soak

`scripts/vsession-soak.sh` alternates 50 fresh matrices (four separate sessions) and 50 chained
matrices (one session), 40 checks each. Final driver-authoritative run: **100 runs (50 fresh +
50 chained), 4,000 checks, 0 flakes, 0 user-attributed events** while the user was active. The
pre-fix no-retry run was 100 runs / 4,017 checks / 17 user-attributed events / 3 failing runs
(10 failed checks): two lost-final-hover coalescing cases (REG-173) and one shared-menu-bar
case (REG-172 quiet press). Raw: `soak-100-2026-12-04.txt`.

Release-gate soak-lite (`VSESSION_SOAK_MODE=chained`, 10 chained): **400 checks, 0 flakes**;
raw `soak-lite-10-2026-12-04.txt`. The independent-review hidden gate
(adds sidebar hover, status semantics, settings identity and per-scenario safety) PASSes:
hidden-flow **17/17**, reg027 **8/8** (+canary 7/8), reg076 **6/6** (+5/6), menu **9/9**,
activation **7/7** (+canary 5/7), preflight **5/5**, scroll **9/9 ×3** (+canary 8/9 ×3),
hotkey **8/8 ×3** (+leak 7/8, off 6/8 ×3), REG-157 positive **6/6** and override-off negative
**3/3**, canary identity 3/3; final gate **220/220**; raw `gate-review-2026-12-04.txt`.

## (F) Independent-review P1 fixes (REG-158…178)

The review suite is `tools/vsession/tests/run-harness-tests.sh`: **15 Mac tests** (safety env/app,
visible tier, soak exit, expect-fail targets, canary identity, REG-157 negative, safety
attribution, away approval, cursor authority, pixel route, monitor wrapper, scenario
paths/safety, canary builder, away bundle, CF/ADR) plus the
`reg_158`/`reg_170`/`reg_172` Rust guards. They were **red 16/16** on 32c1ea0 (15 Mac tests plus the tier guard) and are **green
15/15** on the Mac checkout; `cargo test -p glance-core --test regression_guards` is **35/35**
including `reg_158`, `reg_170`, `reg_172`, `reg_174`…`reg_178` in the full tree.
`docs/regressions.md` now has **144** entries (REG-158…178), each with a tier and an executable
release-gate step. `reg_170` scans `scripts` and `tools/vsession` and rejects any harness
launch/activation of another app; the killed idle loop is the red fixture (raw
`docs/red-proof/reg170-killed-loop-red.txt`). The away bundle
now refuses a nonzero current real-cursor gate and parses the cursor/user-window report; the
canary gate verifies bundle id + binary hash. The real-tier other app is the repo-owned
`tools/vsession/peer` (`com.heyimteee.glance.dev.peer`), launched by exact path; it replaces
TextEdit and is used by `gate-settings.sh`, focus-ab and the real-input level transition. The
away bundle compares the virtual `other_front` same-level tie with the real peer. Visible/real
entry points are manual: every one requires `--user-approved-away <token>`; HIDIdleTime is only
an extra abort and no script queues or schedules an away run.

## (G) Authorized away attempt (2026-12-04 16:19, token user-approved-2026-12-04-1619)

Started with Rex (15502) front, production Glance 70548 running untouched, AC power.
Visible oracle: **905/905** decisions, 0 mismatches. Peer tie: **PASS** (peer 2987,
`equal_level_behind`, target 0). Fidelity: first frame 104/103 ms, settle 472/478 ms,
first expanded region 1172.3/1175.7 ms, p50 8.39/8.60 ms, RSS 92.0/92.5 MB. Real run 0
passed key/click/rows/tab/gear/menu/reach/bottom-left but reported `esc=false` and `level=false`;
the run then aborted at `postMouse point=820,557 owner=Glance(70548)` — the user's production
Glance window occupies the peer/Settings outside-Settings point. No real click was delivered to
a user window; cursor restored to 567.890625,396.9453125, front returned to Rex (15502) after
the peer quit. The immediate real-gate `user_ok=false` read saw peer 3242 during teardown.
The away bundle cannot complete until the user closes/repositions production Glance; no user
app was activated or quit by the harness. Raw: `away-authority-*`.

## (H) Dynamic placement / remaining real tier (2026-12-04 16:19 approval)

Second-review safety fixes: `real-click` removed; no-go now covers every non-test window on
every layer plus menu-bar/Dock chrome; visible starts require the token (idle never authorizes);
hidden uses the validated `otherFront` model (hidden peer tie PASS); peer launcher is exact-path/
exact-PID with bundle validation; unknown WS levels fail closed; lower per-pixel candidates no
longer veto a higher valid route; userOK includes all user windows; manifest tags are routing
semantics. The remaining real tier was not started after these changes: HIDIdleTime was **396 s**,
below 600 s, while front was Rex. The new read-only free-region placement also finds no free
720×500 Settings region plus 800×560 peer region with the current user windows (Rex full-screen
`0,39,1800×1130`; production Glance `540,354,720×500`; System Settings `221,125,740×1040`), so the
real gate would abort with `no_free_region` rather than cover a user window. No user window or app
was moved, activated, or quit. Pure placement/teardown fixtures are REG-174/175; Rust guards
**33/33**.

## (I) Menu-bar oracle fix and latest away stop

Dense top-strip measurement at the failing point: point (1219.5,0) is inside the panel frame
(560..1240, top 220), WS tag mode `0x400` accept, pixel alpha true at y=0/0.5 and false for
x>=1220; stable WindowServer answer is the panel, while the mismatch was Finder’s menu bar
(level 24) at the top row during collapse/transition. Added the menu-bar priority rule
(`ws.level >= 24 && point.y < 25 && ws.pid != self` → other); route unit test **65 checks**;
visible oracle **911/911, 0 mismatches** with the dense sweep.

Latest approved away attempt: oracle PASS 911/911; peer tie PASS; fidelity visible/hidden first
frame 103/104 ms, settle 481/477 ms, first region 1183.5/1166.3 ms, p50 8.27/8.64 ms,
RSS 92.4/92.4 MB. The real gate aborted `exit 6 no_free_region`: current user/chrome windows
include WindowServer menu bar and a full-screen `Screenshot` window at layer 24, plus Dock/
Notification Center; no free Settings+peer region exists. No user app was touched; front Finder.
Raw: `away-final-2029c.log`.

## (J) Atomic oracle and WS no-go

Dense visible oracle after reverting the menu-bar rule: **225 atomic checks, 0 mismatches,
8 transients** (all at panel top/edge transitions, reported). Hidden top-strip test routes
LOCAL (`above_ws`, WS menu bar) and passes. The no-go is now WindowServer topmost ownership:
Finder desktop permits hover but never clicks; Dock/menu bar/user windows block; Test/peer
answers allow. Grid placement found Settings **180,629** and peer **920,569**. The real gate
aborted `exit 5` at a click point `(661,589)` whose WS owner is Finder desktop
`wid=54 level=-2147483603`; no user click was delivered. The t84 test binary predates
`GLANCE_SETTINGS_ORIGIN`, so dynamic Settings placement was not honored; this is a real
remaining harness/product-build mismatch, not a safety waiver. Cursor restored, front Finder,
no current session.

## (E) Release-gate tiers

`scripts/verify-release-gate.sh` runs the hidden gate and the 10-chain soak-lite for a plain
`--final`; `--final --visible-only` proves that hidden tier with `glance-gate proved` and runs the
visible memory stages. The away run (visible oracle/fidelity, ten real-cursor rounds, perf/RSS)
is the gate runner's away mode; REG-154 is retired. Every `docs/regressions.md` row has a Tier (`headless`, `hidden`, `visible`,
`real-cursor`, `real-display-perf`); `regression_guards.rs` rejects unknown/empty tiers and
requires each tier to have a named release-gate step. 135 rows updated; reg_000 PASS.

## (D) Away-window bundle

`scripts/vsession-away-bundle.sh` is the fallback bundle (one command): visible oracle sweep,
visible vs hidden fidelity, hidden chained reference, real-cursor current build (10 runs). The
release path is `glance-gate prepare --for away` (hidden gate + soak, hidden chain, hidden
fidelity, compilation, rehearsal) and `glance-gate run --mode away` (30 s quiet, visible
Settings, window order, ten real-cursor rounds, oracle, peer tie, visible fidelity, comparison,
record, `--final --visible-only`). REG-154 is retired; the guard waits 30 s and stops on Discord,
microphone, camera or real input. Not run while the user is present.
