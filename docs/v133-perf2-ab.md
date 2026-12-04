# v1.3.3 perf2 A/B and idle-CPU evidence (2026-12-05)

Hidden tier only, on the MacBook Pro (macOS 27.2.1, 26B131), during the user's
Discord video call. Load was continuously sampled by `scripts/vsession-load.py`;
**every run was busy** (other-process mean 117–164 %, max 184–538 %, load1
2.54–3.45). Absolute timing ceilings are therefore not certifiable tonight; only
relative comparisons are used.

## A/B method

- (b) release candidate `c10f351` with all four perf2 flags set to `0`.
- (c) the same binary with all four flags set to `1`.
- Same `GlancePerf.app` (`com.heyimteee.glance.dev.perf2`), fresh data root,
  same hidden `gate-settings` path, `GLANCE_GATE_FAST=1`, alternating b/c for
  10 pairs. One peer per run; no visible window.
- Statistics: pairwise median difference c−b with a 10,000-resample bootstrap
  95 % CI, plus a two-sided Mann–Whitney U (normal approximation, tie-corrected).
  Negative is better for all metrics except drops/gaps/block.

| metric | b median / p90 | c median / p90 | c−b median [95 % CI] | c<b | MW p |
|---|---:|---:|---:|---:|---:|
| open ms | 182.5 / 211 | 195 / 241 | +11 [−29, 47] | 4/10 | 0.65 |
| first frame ms | 201 / 234 | 214.5 / 263 | +11.5 [−23, 46] | 4/10 | 0.45 |
| Media visible ms | 14.5 / 17 | 15 / 18 | +1 [−4, 4.5] | 4/10 | 0.54 |
| Media commit ms | 10.5 / 14 | 11 / 13 | −1.5 [−4, 3] | 6/10 | 0.91 |
| Media drops | 2.5 / 3 | 3 / 4 | 0 [−1, 1.5] | 3/10 | 0.49 |
| Media send ms | 4 / 4 | 5 / 6 | +1 [0, 2] | 2/10 | 0.081 |
| Media main block ms | 3 / 6 | 9 / 17 | **+5.5 [2, 11.5]** | 1/10 | **0.017** |
| Memory visible ms | 5.5 / 13 | 6.5 / 10 | +1 [−2.5, 4] | 4/10 | 0.85 |
| Memory drops | 3 / 4 | 3 / 4 | 0 [−1, 1.5] | 3/10 | 0.65 |
| General visible ms | 7.5 / 9 | 6.5 / 12 | +0.5 [−5, 3] | 4/10 | 0.65 |
| Preview visible ms | 27.5 / 48 | 28.5 / 49 | −0.5 [−11, 18] | 5/10 | 0.57 |
| Preview gaps | 28 / 31 | 29.5 / 33 | +0.5 [−0.5, 3] | 2/10 | 0.16 |
| idle pane 2 (2 s) | 0.3 / 0.3 | 0.3 / 0.4 | 0 [−0.1, 0] | 5/10 | 0.60 |

**Decision: drop all four flags.** Nothing improved; Media main-block and
pre-click send got worse. The branch reverts the perf commit.

v1.3.2 could not be measured with this gate: the tag has no
`--glance-harness=gate-settings` path (`strings` count 0), so an interleaved
a/b/c comparison is impossible. Its historical instrumented baseline is
open 137–198 ms and tab switch 15–138 ms with 4–10 dropped frames; that is
context, not a same-harness comparison, so the claim "b no worse than a" is
**not made**.

## Idle CPU with media (Settings open)

`gate-settings --hidden` with a synthetic track injected immediately before the
Settings open, so the compact pill is active and `SettingsOpened` takes its
keep-the-pill branch. 30 s per pane, same build, same load tier:

| pane | playing total / main | paused total / main |
|---|---:|---:|
| General | 0.565 / 0.558 % | 0.024 / 0.019 % |
| Media | 0.552 / 0.549 % | 0.075 / 0.071 % |
| Memory | 0.928 / 0.900 % | 0.175 / 0.155 % |

The 0.55–0.93 % reproduces the reported media-playing number, but `sample` of
the main thread (8 s during the Media pane) attributes it to the virtual-session
dylib, not Glance: 254 + 109 samples in
`vp_enforce_hidden` → `vp_lowest_wallpaper_layer` →
`SLWindowListCopyWindowInfo`. The media wakeups make the run-loop observer run
that window-list scan; no Glance product frame is in the heavy stack. Paused
drops it by 5–23×. **Proven cause in the hidden tier: vpointer hidden-level
enforcement, i.e. tool overhead. A Glance product cause is not reproduced;
visible real-use media idle still needs the calibration window.**

## Hidden vs visible memory

- Hidden `gate-settings` open 42.2–43.1 MB across full, QA-off and
  `GLANCE_VLOG=0` runs; close 38.1–42.1 MB.
- Visible same build: open ~26.5 MB, close ~24.4 MB.
- `vmmap`: hidden open has `Malloc Small` 27.3 MB, `mapped file` 14.8 MB,
  graphics 0.00 MB; `heap` shows 13.8 MB live in 67,867 nodes (largest class
  `CFString` 0.27 MB). The gap is dirty/high-water malloc pages, not live
  Glance objects.
- The peer is a separate process; captures and logs are off in the runs above.

**Attribution: tool overhead from the injected vpointer dylib / hidden window
level, not a Glance hidden-mode allocation.** The app's own graphics stay at
0.00 MB. The hidden memory target must not be compared with the visible
ceiling; visible memory is certified in the calibration window.
