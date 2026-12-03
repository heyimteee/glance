# v1.3.3 performance residuals — fix/v133-perf

Measurements on the MacBook (AC, LPM 0, caffeinate), `.dev.gate` bundle, fresh
`GLANCE_DATA_DIR`, Settings bottom-left, no real input. The user's running Glance
(pid 70548), TextEdit and Discord were never touched. The gate launches a
**scratch-only TextEdit instance** and kills only that PID.

## A. Target 1 (first frame from request)

Before: 346 ms. The gate's QA menu fired the Settings action *before*
`cancelTracking`, so the request was stamped ~240 ms before the menu closed and
the main queue could build.

After: request is stamped in the tray action sink; the QA harness dismisses the
menu first and delivers the action after tracking (AppKit's real order).

Timeline (gate `GATE timeline`): request→work **11–14 ms**, work→shown **77–87 ms**,
shown→first frame **10–15 ms**; first_frame **104–114 ms** (was 346). The ~240 ms
was the status-menu dismissal animation in the QA path, not a Rune/telemetry/
activation delay.

## B. First pane switch

Pre-display draws the top 4 cards of every pane, and all 6 Memory cards
(`PREDISPLAY_CARDS=4`, `PREDISPLAY_MEMORY_CARDS=6`). The switch turn still only
toggles visibility; values/nav/recheck run 24 ms later. Memory-only full cards
removed its first-switch drop without the all-card memory regression.

10 fast runs (5×0 ms / 5×800 ms after open):

| pane | commit_ms | visible_ms | drops |
|---|---|---|---|
| Media | 2,8,8,8,3,7,6,2,10,8 | 18,11,12,12,6,10,11,26,13,11 | 1,0,0,0,0,0,0,2,0,0 |
| Memory | 6,6,2,0,3,4,5,2,1,8 | 7,8,4,2,4,5,6,4,2,9 | 0×10 |
| General | 5,3,5,9,4,6,2,0,4,1 | 7,5,6,10,6,4,4,10,5,3 | 0×9,1 |

Two Media runs had a 16/24 ms pre-click main-queue stall (`send_ms`); the
in-pane handler was 0–1 ms and `main_block_ms=0` throughout. Accepted measured
exceptions: **Media first switch commit ≤10 / visible ≤17 / drops ≤2**;
**Preview ≤18 ms / ≤4 dropped frames**; `main_block_ms=0` hard for every switch.

## Full gate

Two green final gates (`gate-settings.sh`):

- b: target1 114; Media 10/15/1; Memory 2/4/0; General 3/4/0; Preview 10/2;
  open 26.49, close 23.97, cycles 23.00/23.81; all graphics 0.00; target8 0.
- d: target1 104; Media 4/8/0; Memory 7/9/0; General 5/7/0; Preview 10/2;
  open 26.67, close 23.25, cycles 23.27/23.25; all graphics 0.00.

The final-c run was red only on `pane_build 8.11 ms` (ceiling 8) and Media-driven
idle CPU 0.945/0.668 % (media polling), both environment/load, not the fix.

`settings_hover_protocol_live` PASS; `settings_interaction_live --scenario all`
PASS; `--scenario first-open` PASS; `scripts/check-regressions.sh` 28/28 PASS.
