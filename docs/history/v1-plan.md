# Glance v1 plan — frozen history (v1.0–v1.3.3)

> **Frozen v1 plan; do not follow for current behaviour.** This file is the pre-v1
> implementation plan plus the release deltas that were appended to it. It is kept because it
> records the v1 design and the forensic audit, not because it describes the current tree.
>
> Current architecture: [docs/architecture.md](../architecture.md). Current ceilings:
> [ADR 0006](../adr/0006-ceilings-policy.md). Current release notes:
> [CHANGELOG](../../CHANGELOG.md). The retired plan's workspace paths, the old Rune source name
> and the v1.0 pin are preserved as written at the time; none of them is current. In particular,
> the release profile unwinds on panic today (REG-143), because aborting would make every
> AppKit `catch_unwind` guard inert.

## Goal Description

Build **Glance v1**, a **macOS-only**, memory- and speed-first dynamic notch & live activity app inspired by [`boring.notch`](file:///home/tristan/dev/boring.notch), engineered on Anomaly's native GPU-rendered Rust UI framework **[Rune](https://github.com/heyimteee/rune)** (the v1 plan named the upstream `anomalyco/rune`; the current pin is the `81a476506c1b367ae6b24a5d32f8b6a06e51971f` fork revision in `Cargo.toml` for v1.3.x).

Observed macOS Activity Monitor baseline for `TheBoringNotch`: **365.5 MB** physical memory footprint (5 threads, 556 ports, PID 1426 — excluding its separate `BoringNotchXPCHelper` process and `/usr/bin/perl` `mediaremote-adapter.pl` subprocess).

Glance v1 targets **~16–18 MB cold dormant idle (~22 MB once Rune's fixed 5 MB text/image atlases are warm, ≤30 MB after Settings)**, **~22–25 MB compact live pill**, and **~30–46 MB expanded** (**88%–95% RAM reduction**) with sub-millisecond warm wake and zero-tick idle CPU.

## v1.3.3 Release Delta (2026-12-03)

v1.3.3 rebuilds the Settings window and closes the hover, Calendar, media and release-hardening gaps from the #84 audit. Ceilings and permissions are unchanged.

| Area | v1.3.3 decision | Verification |
| :--- | :--- | :--- |
| **Native Settings redesign (#84)** | Settings is a non-activating AppKit panel built in stages (window, chrome, pane) instead of one blocking open. Panes are pre-displayed off-screen, sidebar selection and snapshots prepare before show, and no telemetry/calendar work runs on the display turn. Panels draw with layers only (no `drawRect:` bitmap cache), so `owned unmapped (graphics)` is 0.00 MB at every sample. The notch GPU is released while Settings is open and the closed controller is freed. Measured open **~27 MB** / closed **~23 MB**, open p50 **84 ms** / p95 **89 ms**, row click p50 **46 ms** / p95 **53 ms**, idle 0.009/0.005/0.030 % on General/Media/Memory. Real-input certification: 20/20 cold+warm runs, every row/control first click, gear reopen 20/20, Preview re-key, Esc, level transition. The `contentLayoutGuide` titlebar band and page padding are restored; release builds use `panic = "unwind"` so `objc_guard` containment is active. | `gate-settings.sh` (open/switch/idle/memory/graphics/layout), real-input 20/20, `cold_open_live`, `settings_interaction_live`, `settings_window_qa_live`, `docs/evidence.md` (raw gate dump at `c9d1ea5`). |
| **Hover reliability (#84)** | Five independent wedges are removed: a dismissal fence latched with the pointer away (Toggle/Esc/Trim & Park/park); SettingsClosed was never sent when Settings was closed during its staged build; SettingsOpened was sent only on open, not on losing key; full-screen `any_app` auto-hide blocked the prewarm a deliberate hover needs; and every transition re-armed the monitor while Settings was frontmost. One Settings-modal invariant now owns every monitor/prewarm arm; full-screen hides only the automatic pill, while a deliberate hover prewarms and opens. | `hover_rearm`, `settings_hover`, `notch_presentation`, parity scenarios for parked-twice, Settings close behind another app, and full-screen after GPU release; `settings_hover_protocol_live`. |
| **Calendar grant flow (#84)** | The grant completion is applied directly instead of waiting on a later status read; a second CTA press re-issues after a lost completion; `calendar_enabled` is persisted from the notch; Events and Reminders are requested sequentially; Settings rechecks authorization on open, activation and pane appearance; every `EKEventStoreChangedNotification` and every expand refetches, even with a loaded week. Each step is logged. | `calendar_flow` (immediate week, restart, sequential Reminders, missing snapshot), `calendar_worker` (two store-change bursts), `calendar_bridge` (stale read never downgrades), `calendar_auth`, `calendar_live`. |
| **Media truth (#84)** | `MediaLabels` provides a source fallback when the artist is empty (`Netflix` / `Google Chrome`) and `duration_known` renders `–:––` for missing, zero or live durations, never `0:00`. One transition diagnostic line is written to `Logs/Glance.log`. Netflix in a full-screen Chrome Space is hidden by the documented Full-Screen Auto-Hide `any_app` policy; `never` keeps the pill and a deliberate hover opens the expanded player. | `media_coverage` (exact Netflix payload, artist-less, live/zero duration), `media_labels`, `music`, parity scenario for no-artist full-screen video. |
| **Data isolation (#84)** | Every persistent path derives from `DataRoot` by bundle identity: production keeps `Application Support/Glance`; dev/test/harness identities get their own directory, and `GLANCE_DATA_DIR` may not point at production. A harness refuses to start unisolated. | ADR 0004, `data_root` tests, harness launch guard. |
| **Diagnostics & regression ledger (#84)** | Hover arm/disarm/suppression lines go to `Logs/hover.log`; product flows and Calendar grant steps go to `Logs/Glance.log`. The regression ledger lists every past bug with root cause, tagged test and seam; [docs/regressions.md](../regressions.md) is the count and the authority, and `regression_guards` enforces its coverage. | `docs/regressions.md`, `regression_guards`, `diag`/`hover_log` tests. |

**v1.3.3 final gate — `hidden gate PASS (expected canaries only), soak 10 runs/420 checks/0 flakes; calibration 26B131-b214bc39 on app code 2add7599 (visible oracle 225/0, real-cursor 10/10, REG-154 confirmation 6/6); visible Settings memory 26.22 MB open / 22.72 MB closed, graphics 0.00 MB; idle CPU 0.099/0.092/0.180 %`.** The quiet-host certification on the reference Apple M4 (macOS 27.2.1, real 220 pt notch) records the final memory and focus evidence for the Settings redesign. `Glance-v1.3.3-arm64.dmg` SHA-256 `6a23ffe1d2bbaacc9fbc2908fce23ebae2afdbfff1a44c077929305cbc9e698e`. Ceilings are the values documented at the time (deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%); the current contract is [ADR 0006](../adr/0006-ceilings-policy.md), and the 43-stage focus/cursor/key evidence must remain unchanged.

## v1.3.2 Release Delta (2026-11-30)

v1.3.2 closes the P2 items from the #82 interaction audit and hardens the long-session media and Settings paths. Product behavior and every ceiling stay unchanged.

| Area | v1.3.2 decision | Verification |
| :--- | :--- | :--- |
| **Hour-long media** | Expanded labels could remain the stale compact glyph clock after the notch hid: `hide()` left the compact glyphs visible and the next expanded `apply()` returned early because its mode flag was already false. `hide()` now hides every glyph and restores the shared text layer, `enter_mode(false)` enforces the expanded layers, and expanded `apply()` always rewrites both text layers. `media_time_label_width` reserves the longest format in play (`h:mm:ss`, up to `10:00:00`) and shrinks the seek track by exactly the same amount on both sides; compact slots grow from 5 to 8 glyph cells, shrink 9→7 pt only when needed, and use tabular (`tnum`) digits. | `media_labels`, `music` expanded 5,316 s/36,000 s geometry, `media_time_overlay_live`, `hour_media_live` real-screen pixels, e2e hour-media scenario. |
| **Hover re-arm fence** | A passive focus re-arm with the pointer outside changed the tracker but never told the machine, leaving a deliberate-dismissal fence set so hover stopped opening the notch; the same bypass could hold the compact stage's GPU pool (~99 presents, ~54 MB dirty graphics in the gate cross-check). A focus change now emits `Armed { pointer_inside }`; an outside re-arm clears the fence, cancels a pending reveal and restores click-through, `sync_focus_pointer_appkit` re-evaluates without resetting a drag, and compact `PointerWakeArmed { pointer_inside:false }` removes hover. | `hover_rearm`, `hover_live`, `hour_media_live` deep-park hover recovery, gate compact presents. |
| **Cold first Settings open** | On the first window, nav cells/labels swallowed `mouseDown` so `NSTableView` never saw the click, and custom `NSButton` subclasses needed explicit forwarding. Nav-cell hit-testing returns the cell and forwards `mouseDown` to the enclosing table, `ToggleView`/`FocusButtonView` forward to `NSButton`'s tracking path, and sidebar clicks drain the synthetic mouse-up. Status-menu `⌘,`, menu selection and gear paths open and respond inactive/active; `⌘,` is a status-menu key equivalent only, not a global hotkey. | `cold_open_live` inactive + active through the real status menu, `settings_interaction_live` first-open scenario. |
| **Preview & phase label** | Preview is a native Core Animation notch miniature (body, shoulders, centre bump; compact → expanded → compact at the selected MotionSpec duration) plus a real-notch play through `SettingsAction::PreviewNotch`; inactive apps stay inactive and active Settings stays key. The Settings footer now follows the real phase on every change: the host relays `ShowOverlay`, `EnterWarmDormant`, `ParkGpuSurface` and key request/release, and `update_telemetry` normalizes a sample to the authoritative live phase so a stale preview sample cannot pin the label to Expanded. | `settings_session` preview-collapse + stale-sample red test, `cold_open_live` footer-label check, `settings_interaction_live` preview scenario. |
| **Testing protocol** | Real-screen captures of our own bottom-left-placed windows, never forced redraws; hour-media parks its synthetic pointer outside before each scenario so the host cursor cannot choose the starting phase. | `hour_media_live`, `sidebar-live`, Settings QA captures. |

**v1.3.2 final gate — certified at `3167698` (ticket/82-release-v1.3.2).** The quiet-host certification on the reference Apple M4 (macOS 27.2.1, real 220 pt notch) records deep **11.91 MB**, warm **11.91 MB**, compact **18.72 MB**, expanded **28.24 MB**, Settings open **26.33 MB** / warm **24.84 MB**, post-churn **21.27 MB** (churn delta **-0.30 MB**, FD **0**), compact-playing presents/wakes/idle CPU **0 / 0 / 0.0242%**, and `Glance-v1.3.2-arm64.dmg` **11 MB** (11,712,856 bytes) / SHA-256 `e58787c4b5be11793eec0348ec636cd47a8791f0f1c72f244259ffd52319e955`. Advisory evidence: startup high-water **66.58 MB** (settles to 12.16 MB), per-stage peaks compact **75.05 MB**, hover **84.55 MB**, expanded **85.92 MB**, Settings open **26.81 MB** / warm **25.34 MB**, churn max **113.44 MB**, and reveal latency warm p50 **103.81 ms** / p95 **106.77 ms**, release p50 **114.96 ms** / p95 **117.01 ms** (extra p95 **10.23 ms**, release parked 5/5). Ceilings are unchanged from v1.3.1 (deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%), and the 43-stage focus/cursor/key evidence remained unchanged.

## v1.3.1 Release Delta (2026-11-29)

v1.3.1 is a reliability and verification release on top of the certified v1.3.0 memory baseline. It adds no product surface and keeps every ceiling, permission and focus contract unchanged.

| Area | v1.3.1 decision | Verification |
| :--- | :--- | :--- |
| **Settings reliability (#79)** | The crash was `RefCell` re-entrancy: `setDocumentView:` posts `NSViewBoundsDidChangeNotification` synchronously while AppKit is mutating the scroll view, and the observer re-entered Settings state on that stack. Bounds work is now coalesced and deferred to the next run-loop turn, every Settings AppKit callback is guarded by `objc_guard`/`catch_unwind`, and state access uses `try_borrow`. Sidebar selection has one source of truth: selecting a row invalidates the old and new row views in the same display pass, so exactly one accent pill remains. First-open clicks and keys route through the real controls while the window is not key; Preview runs from the shared MotionSpec; `setAutorecalculatesKeyViewLoop(false)` plus an explicit chain returns the keyboard loop to the sidebar table; Settings light/dark tokens keep labels ≥4.5:1. | `settings_session`/edge tests, `settings_interaction_live` reentrancy/first-open/popup/keyboard/lifecycle/stress scenarios, `sidebar-live` dark+light real-screen matrix, `settings_window_qa_live`. |
| **Notch parity & coverage (#80)** | `glance-e2e` is renderer-independent: the same **36 scenarios** (lifecycle/pointer, media/battery, scoped `Cmd+V`/keys, Shelf/drag/drop, Calendar, displays/fullscreen, teardown) run through `NotchDriver` on the virtual `CoreNotchDriver` and the real `LiveAppDriver` (real Rune renderer + `glance-macos`, synthesized in-process `NSEvent`s, private pasteboard, live window/focus/timers/footprint). A 600 s randomized live stress and 90.91% line coverage back the seam; notch-only contrast tokens fix seek trough, battery gauge tracks, paused synth, disabled chevrons, drop-ready rim, AirDrop/tile borders and highlighted Shelf subtitle. | `cargo test -p glance-e2e` (**36/36 virtual and 36/36 live**), `notch_stress` 600 s (746 scenarios, zero invariant failures), coverage report (7765/8541 lines), headless + real-pixel contrast suites. |
| **Testing protocol** | Settings and notch evidence comes from real-screen `CGWindowListCreateImage` captures of our own windows, placed at the screen visibleFrame's bottom-left and ordered front before sampling. Tests never call `displayIfNeeded`/`cacheDisplay` or force a redraw before a capture, so a stale row or a missing invalidation fails the run. Harness windows are env-gated, non-activating, and never move the cursor, touch the general pasteboard, script Helium or use the installed app. | `sidebar-live` and contrast captures review; gate free of forced-redraw helpers. |

**v1.3.1 final gate — certified at `eacd097` (ticket/79-80-release-v1.3.1).** The quiet-host certification on the reference Apple M4 (macOS 27.2.1, real 220 pt notch) records deep **12.00 MB**, warm **12.03 MB**, compact **18.84 MB**, expanded **38.66 MB**, Settings open **26.83 MB** / warm **25.47 MB**, post-churn **21.69 MB** (churn delta **-2.75 MB**, FD **0**), compact-playing presents/wakes/idle CPU **0 / 0 / 0.0295%**, and `Glance-v1.3.1-arm64.dmg` **11 MB** / SHA-256 `fb1d25b9ab4685c584a2ab2246b5e4e33af55ed4fceec4d011d16f52dad8ba46`. Advisory evidence: startup high-water **67.05 MB** (settles to 12.61 MB), per-stage peaks compact **75.14 MB**, hover **86.95 MB**, expanded **88.33 MB**, Settings open **27.14 MB** / warm **25.83 MB**, churn max **113.00 MB**, and reveal latency warm p50 **106.06 ms** / p95 **111.86 ms**, release p50 **115.66 ms** / p95 **117.37 ms** (extra p95 **5.51 ms**, release parked 5/5). Ceilings are unchanged from v1.3.0 (deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%), and the 43-stage focus/cursor/key evidence remained unchanged.

## v1.3.0 Release Delta (2026-11-27)

v1.3 keeps the v1.2 memory, focus and Monochrome contracts and fixes the remaining live-state, entrance, calendar and Shelf gaps, then closes the memory-attribution work that the v1.2 gate could only report:

| Area | v1.3 decision | Verification |
| :--- | :--- | :--- |
| **Grow, not slide** | The overlay canvas is a constant **680 pt** wide in every phase (warm `680×44`, compact `680×52`, expanded `680×220`); only height changes, so the window origin never moves and the proven 680 pt canvas-local grow is what the user sees. The compact pill keeps its `460 pt` silhouette; only the canvas widens. Two extra 2× BGRA drawables cost ~**+0.9 MiB warm / +0.4 MiB compact**; Deep Dormant is unchanged (surface released). | `overlay_grow` (fails on v1.2), `display_geometry`, `monochrome_layout`, headless grow trace. |
| **Native compact live media** | The compact left wing (time + synth) is rendered by the native AppKit media-time overlay. Time: one coalesced wake per displayed second from the rate-aware clock, in-place text layers, no Metal presents, no new thread. Synth: three seeded Core Animation keyframe bars rendered by the window server; Reduce Motion static. Active only while compact + playing; detached on pause/expand/dormant/battery/auto-hide. | `music` native-sink tests, `media_time`, `media_time_overlay_live`, gate `compact_playing` (zero left-wing presents, ≤1 wake/s). |
| **Playback clock truth** | A failed provider position read is unknown, never a known `0:00`. A provider-agnostic content key keeps the running clock across Apple Music/Spotify/browser switches, and a stale backward sample never rewinds. The MediaRemote timestamp is the **measurement instant**: because Chromium browsers republish position only on play/seek/pause, its full non-negative age (minutes during normal playback) is applied with playing-time rules — first measured sample uses the full age, a playing sample is capped by the local playing episode plus receipt latency, and a resume after pause counts only transport latency. Measured observations are authoritative in both drift directions; receipt-aged AppleScript samples keep the stale-backward guard; a metadata-only update followed by the first real measured position is a first sample. The notch-open probe is honoured while the helper streams. | `media_truth`, `playback_clock`, `media_adapter`, live media tests; ADR 0002 amendment. |
| **Calendar access** | Events and Reminders prompts are independent and non-blocking. Each completion/store change re-reads status, recreates the `EKEventStore` and observer, publishes only real status changes, and fetches the week; expanding the notch re-checks status; a refresh never downgrades a grant. | `calendar_bridge`, `calendar_auth`, `calendar_live`. |
| **Calendar week arrows** | Previous/next-week controls move out of the header and flank the week strip as full-height 24 pt pill buttons (13 pt secondary chevrons, 5% resting / 10% hover fill, radius 7). Day cells share the remaining width; the header keeps kicker/date, count and a 10 pt Today pill that dims to tertiary ink while the current week and today are shown. | `calendar_strip` arrow parentage/edges/height, equal day widths, week dispatch, Today pill states. |
| **Shelf AirDrop column & tiles** | Full-height `154 pt` AirDrop drop column left; `400 pt` tray of `88 pt` tiles right, four per page, 16 items. Tiles show a 38 pt thumbnail/category icon, title and subtitle; text entries render a bounded-first-line text tile. Drop geometry returns to left-AirDrop/right-Shelf. | `shelf_ui`, `drop`, `drop_geometry`, headless Shelf scenes. |
| **Image & screenshot paste** | Paste order: file URLs → image data (PNG preferred, TIFF fallback) → text. Image data is size-checked, materialised off-main through the bounded drop cache, content-addressed for dedupe, and staged highlighted; oversized/invalid/cache-full surfaces the rejection badge. | `shelf_image_paste`, `pasteboard_live`. |
| **Multi-selection & Delete** | Ordered selection set with anchor and lead: plain click replaces, `Cmd`-click toggles, `Shift`-click extends. Dragging a selected tile carries every selected file; `Cmd+C` writes all files/text in one write; `Space` Quick Looks the set. `⌫`/`⌦` removes the selection once with a single save, ignores key repeat, selects a neighbour, never touches originals. | `shelf_selection`, `shelf_ui`, `quicklook_live`, `shelf_files`. |
| **Hover-scoped `Cmd+V`** | While hover-expanded, one temporary Carbon `Cmd+V` hotkey (no Accessibility permission) routes the bounded clipboard read into the Shelf and switches tab. It is released on pointer leave before the collapse delay and on collapse/dormant/suspend/quit, never registered in background/gate mode, never requests overlay keys, and yields to secure input. | `shelf_paste_hotkey`, `hotkey_live`, gate hover-paste suppression; ADR 0003. |
| **Native AppKit Settings (#62)** | The Rune/Metal Settings host is replaced by a lazily created, drawn-rect AppKit window: sidebar, three panes, `NSScrollView` document swap, focus chain, Cmd-W/Esc close, appearance restyle and observer/timer teardown. Panes are built on demand and released on close. The Memory pane keeps the settled `Measuring…` sample, per-session peak, resident/CPU/FD telemetry and a separate GPU-driver-pool row, with no periodic repaint. Measured **~38–39 MB** peak/settled and **~38 MB** warm versus **~114 MB** with the Rune host; focus handoff/restore and the 55 MB ceiling are unchanged. | `settings_session`, native Settings live/QA harness, gate `settings_open`/warm/close/reopen, FD delta and focus evidence. |
| **GPU release & prewarm (#63)** | A one-shot Rune timer fires 3 s after the shell settles into Warm Dormant with no pending reveal, emits `ReleaseGpuSurface`, hides the panel and drops its surface, renderer and Metal device while phase/caches stay WarmDormant. The next hover prewarms during the hover delay through `OverlayHandle::prewarm()` (not a fake show), so the first content frame is a real reveal. Cancelled by hover, compact media, drag-in, Settings, display suspend and force-Deep-Dormant. Measured: idle footprint **18.7 → 14.8 MB**, ~**26 MB** AGX pool returned, released grow **~118 fps** (p50 8.34 / p95 9.42 ms), release parked 12/12, extra reveal p95 inside one frame. | `notch_machine` GPU-release policy, `notch_shell` wake, `GLANCE_PACING_PROBE`, gate `GATE_REVEAL_LATENCY`. |
| **Memory evidence (#52, #64)** | The gate samples stage-local peaks every 40 ms with `/usr/bin/footprint` category evidence (peak, time-to-peak, settled, transient, time above settled, area), records the one-time startup high-water separately, and runs a 10-cycle fast churn. ImageIO decodes artwork directly to its 176 px display size instead of a full-resolution RGBA frame; malloc-zone relief runs on a short-lived worker off the main thread. Rune's layer budget scales isolated-group targets to two window layers (32 MiB cap) and grows glyph atlas pages on demand. A separate opt-in 20-minute `GLANCE_SOAK` / `--soak` run replays hover/tab/calendar/media/Settings for allocator evidence only and asserts no ceiling. | `StagePeak`/gate-line parsers, artwork fixture + fallback tests, `verify-release-gate.sh --functional`, #64 soak notes. |
| **Unchanged focus & budgets** | Hover still never requests keys; no new permissions, idle thread or idle CPU. Ceilings stay deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%. The gate adds a compact-playing stage with zero left-wing Metal presents and ≤1 wake per displayed second. | `background`, `focus_evidence`, `gate_mode`, `verify-release-gate.sh --functional`. |

**v1.3 development memory measurements (not final certification).** The native Settings window measured **~38–39 MB** peak/settled (~38 MB warm) against **~114 MB** with the Rune host. #63 returned the **~26 MB** AGX pool and paced released grows at **~118 fps**. The 20-minute #64 soak recorded Malloc Small growing **33 → 39 MB**, a settled footprint of **50.05 MB** and **77.7%** DefaultMallocZone fragmentation; no allocator, trim or GPU-retention experiment beat that floor, so none shipped. These are evidence for v1.4, not release ceilings.

**v1.3.0 final gate — certified at `00cb027` (ticket/61-release).** The quiet-host certification on the reference Apple M4 (macOS 27.2.1, real 220 pt notch) records deep **12.05 MB**, warm **12.05 MB**, compact **18.99 MB**, expanded **30.63 MB**, Settings open **26.24 MB** / warm **24.78 MB**, post-churn **21.25 MB** (churn delta **-0.38 MB**, FD **0**), compact-playing presents/wakes/idle CPU **0 / 0 / 0.0314%**, and `Glance-v1.3.0-arm64.dmg` **11 MB** / SHA-256 `7273c8ef2530684aaa063b8fdd0610142abd56d575b50ca6ba61617685c84bc4`. Advisory evidence: startup high-water **66.94 MB** (settles to 12.58 MB), per-stage peaks warm **67.50 MB**, compact **75.30 MB**, expanded **88.36 MB**, post-churn **113.61 MB**, reveal latency p50 **254.40 ms** / p95 **256.36 ms**. The 43-stage focus/cursor/key evidence remained unchanged.

### Known Issues (v1.3.3)

- **Startup GPU high-water 71–95 MB.** The one-time Metal/AGX shader, binary-archive and drawable pools are paid at launch; the process settles to the dormant footprint. `GATE_STARTUP_PEAK` records it separately and it is not a ceiling.
- **Hover GPU-driver pool ~55 MB while the Rune notch draws.** The AGX `Owned physical footprint (unmapped) (graphics)` pool is live only while the Metal overlay draws; it is reclaimable after idle and freed when #63 drops the device.
- **Malloc fragmentation floor ~50 MB with Metal.** DefaultMallocZone reserves ~60 MB while only ~17 MB is live (77.7% fragmented in the #64 soak); the Metal binary-archive re-parse after a GPU release seeds the small-allocation churn, and `malloc_zone_pressure_relief` cannot return whole pages.
- **Addressed by the planned v1.4.0 native Core Animation notch**, which removes the Metal device, drawable and AGX pool; the prototype measured **16.44 MB** settled / **16.61 MB** lifetime peak at 120 fps. The v1.3.2 final-gate values are certified above at `3167698`; the v1.3.3 certified values are recorded in the final-gate paragraph above and in [CHANGELOG.md](../../CHANGELOG.md).
- **Ad-hoc signing.** Glance is not notarised; after updating, macOS may ask for Calendar access once more.
- **⌘, is not a global hotkey.** It works only as the status menu's key equivalent (or the gear button); with the menu closed no global shortcut is registered.

## v1.2.0 Release Delta (2026-11-27)

v1.2 keeps the v1 memory architecture, replaces the warm Soft Studio direction with **Monochrome Studio**, and closes the remaining focus, Shelf, compact and media/wake/Settings truth gaps:

| Area | v1.2 decision | Verification |
| :--- | :--- | :--- |
| **Monochrome notch** | Black-dominant near-black canvas, no per-section cards, one 54/46 media-calendar split with a single hairline, centered player and empty state, plain underline tabs, system SF Pro Text with tabular figures, one glacier accent. | `monochrome_layout`, theme/contrast tests, headless compact/Home/Shelf/Calendar snapshots. |
| **Media truth** | Monotonic playback clock, media-session lifecycle probe/grace/parent-death watchdog, artwork retained across pause/play/helper restart/Deep Dormant/reopen. | `media_clock`, lifecycle/artwork live tests, headless scenes. |
| **Native media time** | Native 1 Hz elapsed/seek layer (4 Hz scrubbing), no 15 s Rune scrubber cadence and no full-window repaint. | Native geometry/seek live tests; 0 Rune presents for the row. |
| **First-frame wake** | Surface prewarm, expanded content on the first grow frame with a rectangular scissor clip, no blank shell, no right-slide collapse. | Wake p50/p95 trace, headless grow/collapse. |
| **MotionSpec** | One persisted motion spec; animation speed 0.5×–2.0×, separate hover delay, Reduce Motion override. | Motion/speed tests, persisted config. |
| **Settings truth** | Neutral system light/dark, one `Measuring…` → settled current footprint, movable borderless window, centered AirDrop; Host/Runtime released on close and lazily recreated. *(v1.3 supersedes the Rune host with the native AppKit window, #62.)* | Settings UI/live tests, settled release gate. |
| **Focus safety** | Rune `KeyPolicy::Explicit` plus `acceptsFirstMouse`; hover, media, compact and automatic reveals never request keys. Shelf keys only after an explicit Shelf selection; collapse releases them. Settings is a non-activating panel: opening keeps the user's app frontmost and closing never restores or activates another app (#97); background gate/live opens use `show()` only. | Hidden-tier `settings-close-focus`, background gate focus/cursor/key evidence. |
| **Shelf text & clipboard** | File/Text shelf entries (16 items, 64 KiB/text, 256 KiB total, exact-content dedupe), real file-URL `Cmd+C` with path text fallback, bounded `Cmd+V` staging, paste-into-Shelf, tab switch/highlight. | `shelf_files`, `shelf_ui`, `pasteboard_live`. |
| **Quick Look** | Native `QLPreviewPanel` for the selected file or a private temp text snippet; Space opens, Space/Escape close, Shelf keys restored, no timer/thread/FD leak. | `shelf_quicklook`, `quicklook_live`. |
| **Compact mirror** | Symmetric 460 total silhouette (448 core, wings derived from the real housing: 123 pt at 202, 114 pt at 220); 8 pt cover clearance from the real notch; spectrum + live elapsed/duration left; left-aligned title/artist ellipsize in the remaining wing; fixed 680×52 canvas and expanded player unchanged. | `monochrome_layout` (202 + 220 geometry), `music`, headless compact snapshot. |
| **Background-safe gate** | `BackgroundMode` drops every `RequestOverlayKeys`; Settings opens show-only. `--functional` runs all stages with memory evidence only; `--final` is the quiet-host certification. Per-stage frontmost/key-window/cursor/activation evidence. | `background`, `focus_evidence`, `gate_mode`, `verify-release-gate.sh --functional`. |
| **Memory contract** | Settled samples for Settings first/warm, compact and expanded (≥14 s, two readings ≤1 MB apart), category evidence; Rune lazy 256 KiB atlas + at-rest release; unchanged 18/22/30/46/55 MB ceilings. | `verify-release-gate.sh`, `vmmap`/`heap`, 10-cycle churn. |

The final v1.2.0 quiet-host gate (2026-11-27, real 220 pt notch) certified deep **17.74 MB**, warm **19.42 MB**, compact **23.77 MB**, expanded **37.36 MB**, Settings open **40.91 MB** / warm **44.95 MB**, and post-churn **28.45 MB** (churn delta **+1.59 MB**, FD **0**), with 43-stage focus/cursor/key evidence unchanged. `Glance-v1.2.0-arm64.dmg` is **11 MB**, SHA-256 `ec3662505b41437e7620a53265a6388acc54418c6e75279b7ca20e4b33010c07`. Ceilings and thresholds are unchanged.

## v1.1.0 Release Delta (2026-11-25)

v1.1 keeps the v1 memory architecture and closes the interaction gaps that made the notch feel unreliable. The release adds:

| Area | v1.1 decision | Verification |
| :--- | :--- | :--- |
| **Drops** | Glance-owned AppKit drop destination on the overlay panel; one shared `DropLayout` feeds hit-testing and rendering; zone-explicit Shelf/AirDrop routing; neutral drop-ready rim; Finder URLs, file promises, and header-probed PNG/TIFF into a 32-entry / 256 MiB app cache. | Core drop/rejection tests, macOS pasteboard + geometry tests, headless drop scenes, live Finder QA checklist. |
| **Hover & entrance** | Passive wake band is the closed silhouette +48 pt wide / +8 pt tall with 12/4 pt exit hysteresis; 100 ms default edge-hover delay; synthetic re-arm after a 120 ms debounce; deliberate-dismissal fence; two-frame shell presentation captures the previous geometry, then a height-led 0.36 s grow with a fixed top/center; collapse shrinks before the overlay resize; Reduce Motion settles immediately. | `hover_rearm`, `presentation`, `display_geometry`, `hover_tracker`, `notch_presentation`, live hover harness, headless grow trace. |
| **Tabs** | One matched capsule carries the active tab fill, icon, label, and count; the old sibling pill is removed; `matched_crop` keeps children at final size and `Transition::none()` avoids a replay fade. | `tab_capsule` frame strips (48 frames), headless expanded snapshot. |
| **Calendar** | `CalendarWeekSnapshot` with seven `CalendarDayBounds` from `NSCalendar`/`dateByAddingUnit(.Day)` (23/25 h DST days exact); one week event predicate + one bounded reminder fetch; a seven-date bar, previous/next-week and Today controls, and a bounded scrollable selected-day list. Caps: 512 items/week, 96/day, 128 KiB. | Core DST/time-zone grouping, macOS `calendar_live` boundaries, UI week/scroll tests, headless week/scroll scenes. |
| **Browser media** | `MediaProvider::MediaRemote` tracks with a real source bundle/label; a media hub arbitrates native vs system sources; a lazy CoreAudio process-output watcher starts Apple-signed Perl + the vendored BSD-3 MediaRemote adapter only after ~500 ms of sustained non-system audio, health-checks first, stops after an 8 s idle grace, and reports measured memory after the first snapshot (refreshed every 5 s while active). | `media_adapter` parsing, `media_source_arbitration`, live `media_adapter_live`, deterministic `media_supervisor_trigger`, Settings status tests. |
| **Budgets** | The helper-off gate keeps the v1 deep/warm/compact/expanded and post-churn ceilings; the Settings-open stages use a 55 MB ceiling with a ≤15 MB dirty-graphics check. Helper-on totals are reported separately as app + helper: the reference helper measured **20.5 MB resident / 5.6 MB phys_footprint** while streaming (no live Now Playing track was available; the first-snapshot track measurement remains live QA). On the long-running loaded reference Mac the post-#17 tree measured **25.24 MB compact / 44.91 MB expanded**; v1.1.0 subsequently shipped. The v1.2.0 final gate uses the settled quiet-host contract. | `scripts/verify-release-gate.sh` + `/usr/bin/footprint` cross-check; helper RSS measured after stream load. |

The browser-extension + loopback bridge remains the v1.2 successor; v1.1's adapter is a bounded bridge, not an App Store path (ADR 0001).

---

## Locked v1 Decisions

| Decision | Finalized Choice |
| :--- | :--- |
| **Target Platform** | **macOS-only** for v1 (Apple Silicon, macOS 14+ Sonoma / 15+ Sequoia). The v1 decision named Intel as well, but no Intel artifact was built; every shipped DMG is `arm64` only. |
| **v1 Feature Scope** | 1. **Notch Shell** (concave `NotchShape`, hover/click expansion, level-27 overlay, click-through outside silhouette, `NSStatusItem` tray)<br>2. **Multi-Monitor Display Switching & Full-Screen Media Auto-Hide** (display UUID targeting, automatic display-switch on connect/disconnect, auto-hide during full-screen media)<br>3. **Music Live Activity + Controls** (native zero-subprocess Apple Music & Spotify, optional lean universal MediaRemote adapter, 176px downscaled art, 16×16 OKLCH tint, `Live<f32>` spectrum & scrubber)<br>4. **Battery Live Activity** (event-driven IOKit charging, percentage, low-power alerts)<br>5. **Lazy Settings + On-Demand `procwatch` Memory View** (native AppKit since v1.3, no Metal host; `ri_phys_footprint`, peak, resident, CPU %, FDs, gauges, unaccounted leak check; sampled on open/Refresh with no periodic repaint)<br>6. **File Shelf** (`on_drop_files`, `drag_out`, JSON bookmark persistence, 16-item bounded LRU QuickLook thumbnail cache)<br>7. **AirDrop & Quick Share** (lazy `NSSharingService` / AirDrop on drop or click, zero startup TIFF caching)<br>8. **Calendar & Reminders** (lazy `EventKit` `EKEventStore` reader for today's events & reminders) |
| **Deferred to v2 / Out of Scope** | **v2:** Webcam Mirror (`NativeSurface`), Lock Screen SkyLight, trackpad swipe gestures.<br>**Omitted (Not Planned):** System HUD replacement (Volume/Brightness/Backlight `CGEventTap`). *(v1 needs **zero Accessibility** and **zero Camera** permissions.)* |
| **Idle Strategy** | **Tier 0 Dormant Mode + Instant Wake** (Two-stage: Warm Dormant `alpha=0` with 0.4 ms wake → Deep Dormant GPU park after 60 s quiet at ~16–18 MB cold (~22 MB once Rune atlases are warm)). |
| **Build & Profile Host** | **Verified via `ssh macbook`**: Apple M4 (`arm64`), macOS `27.2.1`, full Xcode + `metal` compiler, `rsync`, active `console` GUI session. The reference Mac runs `rustc 1.100.0`; code is edited locally, synced via `rsync` to `macbook:~/dev/glance-v13/<worktree>` for builds, headless Metal snapshots, and live `procwatch` profiling. |
| **Rust Toolchain** | **Rust `1.100.0` (latest stable, Edition 2024)** pinned in workspace `rust-toolchain.toml` (`rust-version = "1.100"`). The v1.3.x tree builds, tests and clippy-checks cleanly on the reference Mac with `1.100.0`; Rune git dependencies compile with `--cap-lints=allow`. |

---

## Forensic Audit: Why `TheBoringNotch` Uses 365.5 MB

A direct inspection of [`/home/tristan/dev/boring.notch`](file:///home/tristan/dev/boring.notch) reveals five structural drivers behind its ~365 MB footprint:

| Root Cause | Evidence in `boring.notch` | Estimated Footprint Impact |
| :--- | :--- | ---: |
| **1. Eager Multi-Framework & Window Initialization** | [boringNotchApp.swift](file:///home/tristan/dev/boring.notch/boringNotch/boringNotchApp.swift#L23-L29) eagerly boots Sparkle and instantiates `SettingsWindowController.shared` (creating a full `700×600` `NSWindow` + `NSHostingView(SettingsView)` at launch in [SettingsWindowController.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/Settings/SettingsWindowController.swift#L17-L67)). [ContentView.swift](file:///home/tristan/dev/boring.notch/boringNotch/ContentView.swift#L19-L25) eagerly initializes `WebcamManager.shared` (pulls AVFoundation/CoreMediaIO), `CalendarManager.shared` (`EKEventStore`), and `QuickShareService.shared` (caches every share provider icon as uncompressed `tiffRepresentation` in [QuickShareService.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/Shelf/Services/QuickShareService.swift#L52-L60)). | **~75–110 MB** |
| **2. Oversized Always-Resident Backing Stores & Offscreen Blurs** | [matters.swift](file:///home/tristan/dev/boring.notch/boringNotch/sizing/matters.swift#L16-L17) allocates a permanent `640×210 pt` (`1280×420 px` @ 2×) window even when closed (`185×32 pt`). [ContentView.swift](file:///home/tristan/dev/boring.notch/boringNotch/ContentView.swift#L207) wraps the window in `.compositingGroup()` + `.shadow(...)`. [NotchHomeView.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/Notch/NotchHomeView.swift#L22) adds `.drawingGroup().compositingGroup()` (dedicated offscreen Metal texture) plus four large-radius blurs (`.blur(radius: 40/50/20/30)` at [L54](file:///home/tristan/dev/boring.notch/boringNotch/components/Notch/NotchHomeView.swift#L54), [L80](file:///home/tristan/dev/boring.notch/boringNotch/components/Notch/NotchHomeView.swift#L80), [L460](file:///home/tristan/dev/boring.notch/boringNotch/components/Notch/NotchHomeView.swift#L460), [L465](file:///home/tristan/dev/boring.notch/boringNotch/components/Notch/NotchHomeView.swift#L465)). | **~90–140 MB** |
| **3. Unbounded Full-Res Artwork, Thumbnails & `CIContext`** | [NowPlayingController.swift](file:///home/tristan/dev/boring.notch/boringNotch/MediaControllers/NowPlayingController.swift#L269-L275) decodes base64 artwork from a Perl JSON pipe into `Data`, duplicated in [MusicManager.swift](file:///home/tristan/dev/boring.notch/boringNotch/managers/MusicManager.swift#L57), then decoded into a full-res `NSImage` (up to `3000×3000` = 36 MB RGBA) despite rendering at `90×90 pt`. [NSImage+Extensions.swift](file:///home/tristan/dev/boring.notch/boringNotch/extensions/NSImage+Extensions.swift#L32-L65) allocates another full-res `CGContext` just to average RGB, and [L123](file:///home/tristan/dev/boring.notch/boringNotch/extensions/NSImage+Extensions.swift#L123) spins up a fresh `CIContext` Metal cache. [ThumbnailService.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/Shelf/Services/ThumbnailService.swift#L16) stores QuickLook thumbnails in an unbounded `[String: NSImage]` dictionary with no LRU eviction. | **~60–100 MB** |
| **4. Continuous Timers, Lottie & SwiftUI Graph Churn** | [NotchHomeView.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/Notch/NotchHomeView.swift#L157-L210) runs concurrent `TimelineView` loops; [MusicVisualizer.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/Music/MusicVisualizer.swift#L57-L87) spawns `CABasicAnimation` every 300 ms; [LottieView.swift](file:///home/tristan/dev/boring.notch/boringNotch/components/LottieView.swift#L37) loads Airbnb Lottie; `SwiftUI` AttributeGraph diffs accumulate dirty pages. | **~35–60 MB** |
| **5. Out-of-Process Helpers (Hidden Overhead)** | Persistent `/usr/bin/perl mediaremote-adapter.pl` + `BoringNotchXPCHelper`. | **+15–25 MB** *(separate PIDs)* |

---

## Memory & Speed Optimization Budget (v1)

Grounded directly in Rune's `dev` internals (`metal-backend`, `ATLAS_START_ROWS = 256`, `IMAGE_PAGE_START_ROWS = 128`, `OverlayLevel::AboveOverlays`, `OverlayInput::Regions`, `release_gpu_when_hidden`, `research/30-overlay-gpu-cost.md`, `research/34-own-gpu-plan.md`):

| Memory Component (`ri_phys_footprint`) | Tier 0b: Deep Dormant (>60s) | Tier 0a: Warm Dormant (0–60s) | Tier 1: Compact Pill (`460×38 pt` music; `408×38 pt` battery) | Tier 2: Expanded Notch (`640×190 pt`) |
| :--- | ---: | ---: | ---: | ---: |
| Rust binary dirty pages + AppKit/Foundation base | 5.0 MB | 5.2 MB | 5.5 MB | 6.0 MB |
| Rune native Metal device + precompiled `uber_native.metallib` | 0–4.0 MB | 8.0 MB | 8.5 MB | 9.0 MB |
| `CAMetalLayer` drawables (2× Retina, BGRA8, double-buffered) | 0.0 MB | 0.5 MB | 0.5 MB | 4.3 MB |
| Glyph atlas (`2048×256` R8, lazy growth; no `embedded-fonts`) | 0.0 MB | 0.5 MB | 0.5 MB | 0.5–1.0 MB |
| Image atlas (`1024×128` RGBA; 176px art + max 16×96px thumbs) | 0.0 MB | 0.5 MB | 0.5 MB | 1.0–1.5 MB |
| State, Taffy layout tree, springs, shelf bookmarks, EventKit cache | 2.0 MB | 2.5 MB | 2.5 MB | 4.0–5.5 MB |
| Allocator / Metal driver / IOSurface alignment headroom | 5.0–7.0 MB | 3.0–5.0 MB | 4.0–7.0 MB | 6.0–10.0 MB |
| **Measured Apple M4 v1.0.0 (`ri_phys_footprint`)** | **16.5 MB** | **19.5 MB** | **23.3 MB** | **43.3 MB** |
| **Measured Apple M4 v1.1.0 (helper off, loaded long-running Mac, 2026-11-25)** | **16.6 MB** | **20.5 MB** | **25.2 MB** | **44.9 MB** |
| **Measured Apple M4 v1.3.0 (quiet-host final gate at `00cb027`, 680 pt fixed canvas)** | **12.05 MB** | **12.05 MB** | **18.99 MB** | **30.63 MB** |
| **Wake-to-Visible Latency** | **~15–30 ms** | **~0.4 ms** | **0 ms (live)** | **0 ms (live)** |
| **Savings vs. TheBoringNotch (365.5 MB)** | **-95% to -97%** | **-94%** | **-92% to -94%** | **-89% to -92%** |

> [!NOTE]
> Because v1 omits Webcam Mirror and System HUD `CGEventTap`, **zero AVFoundation/CoreMediaIO camera buffers** and **zero XPC helpers** ever load into memory, keeping even worst-case expanded memory firmly under **46 MB** (measured 43.3–45.4 MB across runs) and cold dormant under **18 MB**. The one bounded exception is the opt-in Browser & System Media helper, which exists only while non-system audio is actually playing and is accounted for separately.
>
> **v1.1.0 gate note (\*):** measured on the long-running loaded reference Mac (macOS 27.2.1, built-in Liquid Retina XDR) after the #17 memory rebuild: deep **16.6 MB**, warm **20.5 MB**, compact **25.24 MB**, expanded **44.91 MB**, Settings open **42.92 MB** / warm **43.47 MB**, with the Settings dirty-graphics check under **15 MB**. Deep, warm, compact and expanded pass their v1 ceilings. The 10-cycle post-churn warmed-deep sample drifted to **34.30 MB** (ceiling 30) under host load in that pre-release run; v1.1.0 subsequently shipped. The v1.3.0 final gate is the current acceptance and uses the settled quiet-host contract. Ceilings and thresholds are unchanged.

### Settings window open (v1.1 / v1.2 settle, v1.3 native)

Measured **42.92 MB** on open and **43.47 MB** on warm reopen with the on-demand Memory tab sample — both under the 55 MB Settings-open ceiling, with dirty graphics below 15 MB — down from **143–173 MB** with the old 1 s telemetry repaint loop. The immediate sample on open still feeds the lifetime peak and subsystem gauges, but it is **not** shown as `CURRENT FOOTPRINT`: the tab renders a neutral `Measuring…` until exactly one one-shot settle sample at ~2.5 s publishes the settled value. Refresh, Trim & Park and tab changes sample on demand and show their immediate value; no periodic frame keeps the visible window's compositor pages dirty. The closed residual stays **≤30 MB**; General/Media tabs were already **~41 MB**.

That settle frame is a full Rune/Metal frame and leaves a transient AGX/compositor pool (~97 MB on the reference M4), which reclaims by ~5.8 s. On v1.2 integration the gate's old 2.8 s read still recorded **139/140 MB** (`settings_open`/warm) even though the UI showed the settled ~42 MB; removing the settle sample measured **41.70/44.02 MB**, confirming the pool — not resident or heap — was the delta. The gate now samples Settings first/warm, compact and expanded at **≥14 s** with a second reading 2 s later (≤1 MB spread), after the first-paint graphics/IOAccelerator pool releases, and asserts the **displayed** value (cross-thread from the UI) is settled and ≤55 MB. The 55 MB ceiling, 46 MB expanded ceiling and ≤15 MB dirty check are unchanged.

**v1.3 native AppKit Settings (#62), redesigned in v1.3.3 (#84).** The Rune settle frame disappeared with the Rune host: the native window measured **~38–39 MB** peak/settled versus **~114 MB** with Rune. v1.3.3 then rebuilt the open path (staged build, off-screen predisplay, layer-only panels) and releases the notch GPU while Settings is open: **~27 MB open / ~23 MB closed**, `owned unmapped (graphics)` **0.00 MB** at every sample, open p50 **84 ms** / p95 **89 ms**, row click p50 **46 ms** / p95 **53 ms**. The `Measuring…` → one-shot 2.5 s settle contract and the 1 Hz light refresh remain; the old ~0.7 s pane-switch transient is gone because panes are pre-displayed and never swap a bitmap-backed document on the display turn.

The Memory tab rates its footprint against the **55 MB Settings-open budget** for the cockpit badge, bar and health, because this window is part of what it measures. The notch phase stays visible as a separate `Notch: Deep Dormant` badge; comparing ~43 MB against Deep Dormant's 18 MB no longer shows a false clay over-budget bar.

---

## System & Flow Architecture

### 1. macOS-Focused Cargo Workspace

```mermaid
flowchart TD
    APP["glance-app (macOS Binary Entrypoint + procwatch + Bundle Scripts)"]
    UI["glance-ui (Rune Views: NotchShell, Compact, Home, Shelf, Calendar)"]
    CORE["glance-core (Pure State Machines, Media/Battery/Shelf/Calendar Models, Image Downscaler)"]
    MAC["glance-macos (objc2-app-kit/FFI: Tray, Hover, Display, Media, Battery, QuickLook, AirDrop, EventKit)"]
    RUNE["anomalyco/rune (metal-backend, default-features=false)"]

    APP --> UI
    APP --> CORE
    APP --> MAC
    APP --> RUNE
    UI --> CORE
    UI --> RUNE
    MAC --> CORE
```

### 2. Zero-Polling Reactive Data Flow

```mermaid
sequenceDiagram
    participant OS as macOS Event Sources
    participant BG as Background Workers (Decode / QuickLook / EventKit)
    participant Loop as Rune Main Event Loop
    participant View as Pure view(state) & Taffy
    participant GPU as Native Metal (1 Draw Call)

    OS->>BG: DistributedNotification / IOKit Battery / EKEventStoreChanged / Global Edge Hover / Drag
    BG->>BG: Deduplicate + Downscale Art (176x176) + 16x16 OKLCH Color / Bounded 96x96 Thumbs
    BG->>Loop: Push compact Event + wake()
    Loop->>Loop: State Machine transition (rune::machine)
    alt High-frequency value (Spectrum bars, playback scrubber)
        Loop->>GPU: Update Live<f32> / Pixels in-place (0 view rebuilds, 0 layout)
    else Structural change (Wake, Expand, Switch Home/Shelf, New Track)
        Loop->>View: Rebuild affected memo() subtree only
        View->>GPU: Diff instances & submit 1 MTLCommandBuffer
    end
    Note over Loop,GPU: Springs settle -> 0 ticks, 0 GPU submits, ~0% CPU
```

### 3. Two-Stage Tier 0 Dormant Lifecycle

```mermaid
stateDiagram-v2
    [*] --> WarmDormant

    WarmDormant: Tier 0a — Warm Dormant (~20-22 MB)
    WarmDormant: Overlay hidden (alpha 0, 680x44 retained)
    WarmDormant: Passive top-edge NSEvent monitor (0 wakes/s)
    WarmDormant: 0.4 ms instant reveal

    DeepDormant: Tier 0b — Deep Dormant (~16-18 MB cold, ~22 MB warm)
    DeepDormant: Metal surface parked + staging/thumb caches trimmed
    DeepDormant: Passive top-edge NSEvent monitor (0 wakes/s)
    DeepDormant: 15-30 ms fast wake

    CompactPill: Tier 1 — Compact Live Activity (~22-25 MB)
    CompactPill: Symmetric 460x38 pt music pill (408x38 pt battery; 680x52 canvas)
    CompactPill: Music mini-pill or Battery charging alert

    ExpandedNotch: Tier 2 — Expanded Notch (~30-46 MB)
    ExpandedNotch: Panel smoothly resizes to 640x190 pt
    ExpandedNotch: Home (Music + Calendar) or Shelf (Drop + AirDrop)

    WarmDormant --> DeepDormant: 60s quiet with no live activity
    WarmDormant --> CompactPill: Music plays / Battery plug-unplug
    DeepDormant --> CompactPill: Music plays / Battery plug-unplug
    WarmDormant --> ExpandedNotch: Pointer enters top notch edge / Drag enters notch / Hotkey
    DeepDormant --> ExpandedNotch: Pointer enters top notch edge / Drag enters notch / Hotkey
    CompactPill --> WarmDormant: Media idle grace expires / Alert finishes
    CompactPill --> ExpandedNotch: Hover / Click / Swipe down / File drag enters notch
    ExpandedNotch --> CompactPill: Leave / Esc / Swipe up (live activity active)
    ExpandedNotch --> WarmDormant: Leave / Esc / Swipe up (no live activity)
```

---

## Detailed Component Plan

### 1. Workspace Root, Toolchain Pin & Stripped Dependencies

#### [NEW] `rust-toolchain.toml`
- Pins the workspace to the latest stable Rust release (`1.100.0`, `2026-11-09`):
  ```toml
  [toolchain]
  channel = "1.100.0"
  components = ["clippy", "rustfmt"]
  ```

#### [NEW] `Cargo.toml`
- Rust **Edition 2024** (`rust-version = "1.100"`).
- Historical v1.0 pin `b9a0563e79e01c9170eb43b5255d03bad383a56d`; the current workspace pins
  the fork revision recorded in [docs/architecture.md](../architecture.md) and `Cargo.toml`.
  ```toml
  [workspace]
  # Historical v1.0 workspace: four members. glance-e2e joined in v1.3.1; the workspace has
  # five members today.
  members = ["crates/glance-core", "crates/glance-macos", "crates/glance-ui", "crates/glance-app"]
  resolver = "2"

  [workspace.package]
  edition = "2024"
  rust-version = "1.100"

  [workspace.dependencies]
  # Historical v1.0 source. The current source is https://github.com/heyimteee/rune.
  rune = { git = "https://github.com/anomalyco/rune", rev = "b9a0563e79e01c9170eb43b5255d03bad383a56d", default-features = false, features = ["metal-backend"] }
  procwatch = { git = "https://github.com/anomalyco/rune", rev = "b9a0563e79e01c9170eb43b5255d03bad383a56d" }

  [profile.release]
  opt-level = 3
  lto = "thin"
  codegen-units = 1
  strip = "symbols"
  # The v1 plan prescribed abort here. REG-143 later showed that this made every AppKit
  # catch_unwind guard inert; the release profile unwinds today (docs/architecture.md).
  ```
- Optional `dev-tooling` feature on `glance-app` enables `rune/tooling` for `--snap`/`--tree`/`--script` headless tests while keeping release binaries completely stripped (-3.48 MB).

---

### 2. Core Domain, State Machines & Image Pipeline (`crates/glance-core`)

#### [NEW] `crates/glance-core/src/machine.rs`
- Uses `rune::machine::{Attempt, Effects, Seq}` to drive `NotchPhase` (`WarmDormant`, `DeepDormant`, `CompactPill`, `ExpandedNotch`), hover enter/leave delays, drag-to-notch auto-open, auto-close fencing (never collapses while an AirDrop/Share picker is active), and deep-dormant 60 s timer.

#### [NEW] `crates/glance-core/src/media.rs`
- `TrackState`, `PlaybackStatus`, pure-math elapsed position estimator (`elapsed + (now - ts) * rate`, zero timers when paused or closed).
- `downscale_cover_art(bytes: &[u8]) -> Option<DownscaledArt>`: decodes JPEG/PNG, resizes to max `176×176` RGBA (`126 KB` hard cap), computes OKLCH dominant/average tint on a `16×16` downsample (`1 KB`), drops source bytes immediately.

#### [NEW] `crates/glance-core/src/shelf.rs`
- `ShelfStore` holding `ShelfItem` entries (file path, security-scoped bookmark bytes, display name, file size, MIME/UTI category).
- Persists to `~/Library/Application Support/Glance/shelf.json`.
- `ThumbnailCache`: strict **16-entry LRU** capped at `96×96×4` per entry (`<= 576 KB` total), with explicit `clear()` on Deep Dormant transition.

#### [NEW] `crates/glance-core/src/calendar.rs`
- Compact `CalendarDaySnapshot` (`Vec<CalendarItem>` containing title, start/end epoch secs, calendar RGB color, is_all_day, is_reminder, completed). Keeps only today's + next 24h items (typically < 2 KB in RAM).

#### [NEW] `crates/glance-core/src/battery.rs`
- `BatteryState` (`level_pct`, `is_plugged`, `is_charging`, `is_low_power`, `minutes_to_full`) + transient notification trigger (`PluggedIn`, `Unplugged`, `LowBattery`).

#### [NEW] `crates/glance-core/src/config.rs`
- Typed TOML config (`~/Library/Application Support/Glance/config.toml`): hover delay, deep-dormant timeout (default 60 s), preferred display UUID, enabled music sources, calendar filter IDs, hide-from-screen-recording toggle, show-menu-bar-icon toggle.

---

### 3. macOS Native Backend (`crates/glance-macos`)

All native integrations run in-process via `objc2` / direct C FFI — **zero XPC helper, zero Perl subprocess by default**.

#### [NEW] `crates/glance-macos/src/display.rs`
- Measures exact hardware notch geometry per `NSScreen` via `safeAreaInsets.top`, `auxiliaryTopLeftArea`, and `auxiliaryTopRightArea`, maps `CGDirectDisplayID` ↔ persistent display UUID, and observes `NSApplicationDidChangeScreenParametersNotification`.

#### [NEW] `crates/glance-macos/src/hover.rs`
- **Zero-poll passive wake detector** for Tier 0 Dormant mode: installs lightweight `NSEvent::addGlobalMonitorForEventsMatchingMask` (`MouseMoved | LeftMouseDragged`), checks if `NSEvent::mouseLocation()` enters the screen's top-center notch rect (plus drag pasteboard change count for file drags), and fires `OverlayHandle::update` ONLY on boundary crossing (0 wakes/s when cursor is elsewhere or stationary).

#### [NEW] `crates/glance-macos/src/tray.rs`
- Native `NSStatusItem` + `NSMenu` (Open Glance, Settings `⌘,`, Memory Monitor, Quit `⌘Q`) owned on the main thread since Rune's `Tray` does not yet support macOS.

#### [NEW] `crates/glance-macos/src/media.rs`
- **Default Zero-Subprocess Providers**:
  - **Apple Music**: `NSDistributedNotificationCenter` (`com.apple.Music.playerInfo`) + lightweight AppleEvent commands (play/pause/next/prev/seek/shuffle/repeat).
  - **Spotify**: `NSDistributedNotificationCenter` (`com.spotify.client.PlaybackStateChanged`) + AppleEvent commands + artwork URL fetch on worker thread (`rune::Latest`) piped straight into `downscale_cover_art`.
- **Optional Universal MediaRemote Provider** *(user toggle in Settings)*: For browsers/other players on macOS 15.4+, supports an opt-in lean adapter that strips/hashes artwork before IPC so megabytes of base64 JSON never hit the UI process.

#### [NEW] `crates/glance-macos/src/battery.rs`
- `IOPSNotificationCreateRunLoopSource` + `NSProcessInfoPowerStateDidChangeNotification` — purely event-driven, 0 polling.

#### [NEW] `crates/glance-macos/src/shelf_io.rs`
- Security-scoped `NSURL` bookmark creation/resolution (`URLBookmarkCreationWithSecurityScope`).
- On-demand `QLThumbnailGenerator` (`QuickLookThumbnailing`) generating `96×96` RGBA thumbnails asynchronously into `ThumbnailCache`.

#### [NEW] `crates/glance-macos/src/airdrop.rs`
- **Lazy** `NSSharingService(named: .sendViaAirDrop)` + `NSSharingServicePicker` — instantiated strictly when the user drops files onto the AirDrop zone or clicks Share on shelf items; direct AirDrop sources its sheet from a lazy, transparent host centered on the active display while the Share picker stays notch-anchored; notifies state machine (`prevent_close = true`) while the share is open and releases the host and references immediately on completion.

#### [NEW] `crates/glance-macos/src/calendar.rs`
- **Lazy** `EKEventStore` initialized only when Calendar is enabled and first requested; observes `EKEventStoreChangedNotification` and refreshes only today's window.

---

### 4. Rune UI & Motion Layer (`crates/glance-ui`)

#### [NEW] `crates/glance-ui/src/icons.rs`
- Compile-time static `rune::Icon` SVG paths (play, pause, next, prev, shuffle, repeat, battery, bolt, folder, file, airdrop, calendar, checkmark, settings, notch left/right concave shoulder fillets) — avoids linking `resvg`.

#### [NEW] `crates/glance-ui/src/notch_shell.rs`
- Single-draw-call concave `NotchShape`: black rounded rect (`bottom_r = 14 -> 24`) flanked by two animated `#000000` concave shoulder `Icon` fillets (`top_r = 6 -> 19`), zero offscreen passes or blur layers.
- Marks only the notch silhouette with `.hit()` under `OverlayInput::Regions` so all surrounding transparent space passes clicks cleanly to the macOS menu bar.
- Handles hover, click, drag-in (`on_drop_files` / `on_drop_hover`), and smooth analytic spring transitions (`motion::SNAPPY`).

#### [UPDATED] `crates/glance-ui/src/music.rs`
- Compact live pills (`680×52` canvas; the visible silhouette stays capped at 460 pt):
  - **Music Mini-Pill**: symmetric `460×38 pt` silhouette (`448` core) with wings derived from the display-reported housing (`123 pt` at 202, `114 pt` at the reference Mac's 220). Left wing: 3-bar `Live<f32>` spectrum at the 12 pt inset plus live elapsed/duration (`theme::number`, tabular) right-aligned before the housing. Right wing: `24×24` rounded album art with an 8 pt clearance from the real housing edge, then a left-aligned title/artist column whose width is the remaining wing; text ellipsizes instead of clipping under the notch.
  - **Battery Alert Pill**: `408×38 pt` alert silhouette; charging/plugged status text on the left wing, animated battery fill gauge + bolt icon on the right wing.

#### [NEW] `crates/glance-ui/src/home.rs`
- Expanded `640×190 pt` Home tab:
  - Header bar: tab switcher (`Home` / `Shelf`), battery pill, settings button.
  - Left column: `90×90` album art with single-pass `.radial_gradient()` OKLCH ambient glow (0 extra textures), track title/artist, `Live<f32>` interactive seek slider, playback transport buttons.
  - Right column: compact **Calendar & Reminders** list (today's upcoming events + checkable reminders, lazy-loaded via `memo()`).

#### [NEW] `crates/glance-ui/src/shelf.rs`
- Expanded `640×190 pt` Shelf tab:
  - Left: **AirDrop drop zone** (`on_drop_files` + `on_drop_hover` highlight → invokes `glance-macos::airdrop` immediately on drop).
  - Right: **File Tray** with `.drag_out(...)` support (drag files straight out of Glance into Finder/Slack/Mail), 96px LRU thumbnails, right-click native `PopupMenu` (AirDrop, Share, Reveal in Finder, Remove).

#### [MOVED] Settings window (`crates/glance-macos/src/settings_window.rs`, v1.3)
- v1.2 built this as `crates/glance-ui/src/settings.rs` on a hidden Rune `App::window` with `release_gpu_when_closed()`. v1.3 (#62) removed that host entirely: Settings is now a lazily created native AppKit window (objc2) with no Rune/Metal device, `NSScrollView` pane documents built on demand and released on close. Measured ~38–39 MB open/settled versus ~114 MB with the Rune host.
- Tabs: **General** (display target, hover delay, deep-dormant timer, screen-capture exclusion), **Media & Calendar** (music backend, calendar selection), and **Memory & Performance** (on-demand `procwatch::snapshot()` telemetry sampled on open, once at ~2.5 s settle, and on Refresh: Current Footprint MB, per-session Peak MB, Resident MB, CPU %, Open FDs, per-subsystem `Gauge` breakdown, separate GPU driver pool, Unaccounted bytes, and one-click "Force Deep Dormant / Trim Caches" button). The window is movable (`setMovable` + background movement) with a full-width drag header.

---

### 5. Entrypoint, Telemetry & macOS Bundle (`crates/glance-app`)

#### [NEW] `crates/glance-app/src/main.rs`
- Installs `#[global_allocator] static ALLOCATOR: procwatch::alloc::Counting` (under profiling/telemetry feature) and registers `procwatch::Gauge`s (`album_art_bytes`, `thumbnail_lru_bytes`).
- Line 1 of `main()`: `rune::prewarm_gpu()`.
- Configures `App::new(...).accessory().gpu_backend(GpuBackend::Metal).keep_running()`, creates the main notch `OverlaySpec` (`OverlayLevel::AboveOverlays`, `OverlayInput::Regions`, `OverlayPlacement::Edge(Top, Center)`), adds the lazy Settings window, and defers `NSStatusItem` + OS observers to `on_ready` for sub-300 ms launch.

#### [NEW] `scripts/bundle-macos.sh`
- Packages `target/release/glance-app` into `Glance.app` with `LSUIElement = true` (accessory app, no Dock icon), `NSCalendarsFullAccessUsageDescription`, `NSRemindersFullAccessUsageDescription`, `NSAppleEventsUsageDescription`, and ad-hoc / Developer ID signing.

---

## Verification Plan

### 0. Toolchain Upgrade, Sync & Remote Build Loop (`rsync` + `ssh macbook`)
First-time toolchain step on `macbook`: upgrade `stable` (`1.99.1` → `1.100.0`) and verify `anomalyco/rune` (`metal-backend`) compiles cleanly on `1.100.0`:
```bash
ssh macbook 'export PATH="$HOME/.cargo/bin:$PATH"; rustup update stable && rustc --version'
```
All Rust edits happen in `/home/tristan/dev/glance` and sync to `macbook:~/dev/glance` (excluding `target/` and `.git/`):
```bash
rsync -az --delete --exclude 'target/' --exclude '.git/' /home/tristan/dev/glance/ macbook:~/dev/glance/
ssh macbook 'export PATH="$HOME/.cargo/bin:$PATH"; cd ~/dev/glance && cargo test --workspace'
```

### 1. Automated Unit & Headless Metal Visual Tests (on `macbook`)
```bash
ssh macbook 'export PATH="$HOME/.cargo/bin:$PATH"; cd ~/dev/glance && \
  cargo test --workspace && \
  cargo run -p glance-app --features dev-tooling -- --scene compact-music --snap target/snaps/compact-music.png --tree target/snaps/compact-music.json && \
  cargo run -p glance-app --features dev-tooling -- --scene expanded-home --snap target/snaps/expanded-home.png && \
  cargo run -p glance-app --features dev-tooling -- --scene expanded-shelf --snap target/snaps/expanded-shelf.png && \
  cargo run -p glance-app --features dev-tooling -- --scene settings-memory --snap target/snaps/settings-memory.png'
rsync -az macbook:~/dev/glance/target/snaps/ /home/tristan/dev/glance/.snaps/
```
- Assert all `NotchPhase` transitions (Warm/Deep Dormant, Compact, Expanded), `downscale_cover_art` `<= 176×176` cap, `ThumbnailCache` 16-item LRU eviction, exact `.hit()` bounding boxes in `--tree` JSON, and visually inspect the pulled Metal PNGs.

### 2. Live macOS `procwatch` + `footprint` Gate (Apple M4 `macbook`)
```bash
ssh macbook 'export PATH="$HOME/.cargo/bin:$PATH"; cd ~/dev/glance && cargo build --release -p glance-app && ./scripts/bundle-macos.sh'
```
- Automated `procwatch` loopback probe + macOS `footprint` verification on the active `tristan` console session:
  - **Deep Dormant (>60 s idle)**: Physical Footprint **≤ 18 MB**, CPU **< 0.02%**, 0 GPU submits/s.
  - **Warm Dormant**: Physical Footprint **≤ 22 MB**, wake latency **< 5 ms**.
  - **Compact Live Music**: Physical Footprint **≤ 30 MB**, CPU **< 0.5%**.
  - **Expanded Churn Test** (100 open/close cycles, 50 track artwork changes, 25 shelf file drops/removals, 10 Settings open/close cycles): Peak **≤ 46 MB**, post-settle delta **< 2 MB** (`unaccounted()` flat, 0 leaked FDs).

### 3. Manual macOS Verification
- Notch aligns cleanly with MacBook hardware notch (`level = 27`), passes clicks outside silhouette to menu bar items, wakes instantaneously on top-edge hover or file drag, AirDrop sheet keeps notch open until dismissed, Calendar shows today's events, and Settings on-demand `procwatch` readout matches macOS Activity Monitor.
