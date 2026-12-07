# Settings clipping: reproduction and root cause (#105)

Status: reproduced red in the hidden tier; the fix is #106. This note records the reproduction,
the minimised sequence and the mechanism; it does not change product code.

## Symptom

On some Settings opens the active page starts too low and is too short: the bottom of the page is
clipped and a blank band sits below it. Measured on General at the 720×500 default:

```text
scroll="24.0,175.0 450.0x285.0"  expected="24.0,16.0 450.0x444.0"
```

159 / 444 ≈ 36 % of the page is missing, matching the user's "around 40 % cropped" report. The
band is the window/content lag at the one-time frame copy, so it varies with the build's fit
phase: the same explorer also caught the 27 pt variant from #91's field logs,
`scroll="24.0,43.0 450.0x417.0"` against the same expected rect. The violation is `scroll-frame`
and it is sticky: the page keeps the short scroll for the rest of the open, through switches and
resizes, until the window is closed.

## Reproduction

```sh
VSESSION_REPRO_SEQUENCE=minimal scripts/vsession-settings-clipping-repro.sh
```

The script builds (or takes `VSESSION_REPRO_APP`) a `--harness` dev bundle, drives the typed
product↔harness seam (ADR 0010) in a hidden session, and exits non-zero if any snapshot fails
the product-authored page-completeness check. It never reads logs.

The seed (default 105) selects the exact delay/action plan; the plan is printed as
`CLIPPING_PLAN` and can be replayed by seed. Delays are drawn from a palette around the
product's own deferred windows (0/2/5/20/24/30 ms) plus longer settle delays up to 250 ms.

Measured on 2026-12-06 on the #104-merged tree (protocol 2):

| Sequence | Runs red | Opens reporting the stale scroll |
|---|---|---|
| minimal (`open; close` × 24), seed 105 | 5 / 5 | 25 / 120 |
| mixed (adds switches/resizes), seed 105 | 5 / 5 | 19 / 120 |

An earlier 12-cycle minimal run against the wrapper's own default-built bundle also caught the
27 pt variant (`24.0,43.0 450.0x417.0`), so the command sees both fit phases and does not depend
on a harness app built by the earlier runs.

**Minimised sequence.** `open` is the only required product action: a single cold open can fail.
The repeated form adds `close` only so the next open starts a fresh staged build; that is what
makes the rate high enough to pin, and each `close`→`open` pair is the reopen lifecycle with a
seeded delay between the two. Switches and resizes are not load-bearing: the minimal sequence is
red 5/5 without them. On #92's 620 pt default the same invariant applies; the expected rect
becomes `24,16 450x564` and the predicted stale copy is `24,175 450x405` (the same 159 pt lag),
to be re-measured when #92 lands.

## What fires

This is audit hypothesis **H-C** (01-F1/F2), with the trigger measured precisely. Tagged
instrumentation (removed before the commit) on a failing cold open:

| Step | Window | Content / detail | Placeholder | Pane scroll |
|---|---|---|---|---|
| `build_content` | 720×500 | 720×500 | — | — |
| between build turns | AppKit fits the staged window to its content: `720×274`, then `720×115` | | | |
| `build_detail` / `ensure_page` copy | **720×115** | content 720×274, detail 274 | **24,175 450×59** | copied **59** |
| `show()` pin | 720×500 | 720×500 | 24,16 450×444 | grows by detail Δ (274→500, +226) → **24,175 450×285** |

`ensure_page` copies `anchor_scroll.frame()` once
(`crates/glance-macos/src/settings_window.rs:3104`). The placeholder is constrained to the
window's content layout guide, so while the window is mid-fit at 115 pt it solves to 59 pt tall.
The pane scroll is frame-based, so `show()`'s 720×500 pin re-solves the placeholder but only
grows the pane scroll by the detail's own delta. The 159 pt band is exactly the content/window
lag (274 − 115), and the copy is never re-derived. The product already names this drift at the
`show()` pin ("the staged pane/layout work can leave the window at the content view's fitting
height"); the pin is simply too late for the pane copy. The same copy path also produced the
smaller 27 pt band from #91's field logs (`24,43 450×417`): the band is the residual lag at the
copy, and its size varies with the fit phase.

One-variable probes on the same build:

- **Probe B:** re-derive the pane scroll from the pinned placeholder at the end of `show()`.
  12/12 opens passed; 2/12 had carried the wrong copy (both `24.0,175.0` → `24.0,16.0`). The
  copied frame alone is the failure. On the #104-merged tree the same probe passed 3/3 24-cycle
  runs (72 opens, 0 violations) while re-deriving 13/72 wrong copies — the repro goes green when
  the copy is re-derived, so it is red-capable rather than always-red.
- **Probe A:** pin the window to 720×500 at the start of `build_detail`, before the pane is
  built. 14/14 opens passed; 9/14 had been mid-fit at that point (5×274, 3×115 with content
  274, 1×274 at another origin). A designed-size window before the copy removes the failure.

The other hypotheses do not fire in these runs:

- **H-A** (a stale `predisplayFinish` consuming the shared cursor) would leave cards hidden or
  transparent. Failing snapshots report `predisplayed=true` and every active row
  `hidden=false alpha=1.00`.
- **H-B** (a stuck layout queue) would leave cards unlaid-out or missing. Failing snapshots
  report `laid_out=true`, `cards` complete and `rows=7/7`; only the clip is short.

## Fix direction (for #106)

- Delete the one-time `scroll.setFrame(anchor_scroll.frame())` copy and derive the pane scroll
  from the pane rect (the placeholder / layout guide) on attach and after every resize.
- Pin the window to its designed size before the initial pane is built, not only before ordering
  front.
- Put the minimal explorer in the hidden gate; it is green only when every open's snapshot has
  no violation.

## Fixed in #106

- `glance_core::settings_geometry::pane_rect` is the one pane-rect rule (detail inset 24/24 and
  the content layout guide inset 8/16). `pane_frame`/`sync_page_frames` apply it when a page is
  installed, attached and after every resize; the placeholder scroll and the copied frame are
  deleted. `settings.geometry` derives `expected_scroll` from the same rule.
- The designed size is pinned in `build_initial_pane` before the pane is built. `show()` no
  longer pins, so `reopen()` still keeps a user-resized size (REG-145).
- The pre-display hide/unhide/alpha chain, the per-card layout queue, the thread-per-step
  selector scheduler and their state cells (`predisplayed`, `predisplay_in_flight`,
  `predisplay_cards`, `pane_layout`, `pane_cards_laid_out`, `pane_laid_out`,
  `pane_layout_scheduled`, `first_show`, `pending_switch`) are deleted. A non-initial page is
  laid out once in its own post-show build turn, below the active page, with no timers,
  per-card cursor or alpha pass; its first paint happens on the switch.
- `scripts/vsession-mac-gate.sh` runs the minimal seeded explorer. The measured cost of the
  deletion is recorded in the ticket's report and the ledger (`REG-T106-1`).

## First switch after #106 (#146)

The deletion moved two costs onto the first Media click. Profile on the #106 tree (hidden tier,
2026-12-06/07), from the switch trace plus a 1 ms `sample` of the main thread:

| Phase | Cost | Where |
|---|---|---|
| Pane layout | 2.6–10.9 ms | `ensure_page` called `sync_page_frames` before the new scroll was in `ui.scrolls`, so a pane built after show kept a 0×0 frame. The first click's `attach_page` set the pane rect for the first time and laid the page out inside the handler. |
| Glyph raster | 11–18 ms | The first unhide made Core Animation draw the page inside the switch commit: `CA::Layer::display_if_needed` → `NSViewBackingLayer display` → `_NSViewDrawRect` → `CABackingStoreUpdate_` → `CGGlyphBuilderLockBitmaps` (sampled). |
| Click dispatch + selection | 1–3 ms | `NSApplication.sendEvent` to `selectionDidChange`. |
| Row/focus/snapshot/geometry | ~0.5–1 ms | `select_row`, `install_focus_chain`, `apply_snapshot_for_pane`, `log_geometry`. |
| AppKit send wrap | 2–4 ms |  |

The merge runs measured 26/27 ms visible (commit 13, handler 10); the #106 archive spans
22–28 ms visible. The fix has two parts, both in the page's own build turn:

- apply the pane rect to the new scroll before it lays out (and leave an already-correct frame
  alone; setting an identical frame still re-runs the scroll view's document layout);
- rasterise the page's visible rect once into an offscreen bitmap
  (`bitmapImageRepForCachingDisplayInRect` + `cacheDisplayInRect`), so the first unhide finds
  the glyph caches warm. It is one synchronous step, bounded by the viewport, with no state, no
  copied frame, no hidden arranged subviews and no deferred selector.

The typed seam makes the first part an invariant: every laid-out page reports its scroll frame
and must fill the pane rect (`SettingsPageGeometry::scroll`, protocol v4), so a pane left at
0×0 for the click is a violation, not just a slow switch. Hidden gate, 3 clean runs on the
merged build: first switch 7/13/6 ms visible, commit 4/9/3 ms, 0/0/1 dropped frames; open
118/121/118 ms. Before: 26/27 ms and 130/131 ms. Preview measured 20/2, 20/4 and 14/2
(ceiling 18/3), the same intermittent shape as #106's 22/6 and 12/3; #146 does not touch the
Preview path.

## Evidence

Durable copies are in `evidence-archive/r105-clipping-repro/`:

- `stage-trace-red-open.log`, `stage-trace-red-reopen.log` — the tagged stage/copy/pin trace;
- `probe-a-window-pin.log` — 14 opens, 9 mid-fit, all pinned, 0 violations;
- `probe-b-rederive.log` — 12 opens, 2 wrong copies re-derived, 0 violations;
- `probeb-merged-1.log` … `probeb-merged-3.log`, `probeb-merged-app.log` — the merged-tree
  green probe (3/3 24-cycle runs, 13/72 wrong copies re-derived);
- `repro-minimal-*.log`, `repro-mixed-*.log` — seeded transcripts;
- `repro-27pt-transcript.log`, `repro-27pt-app.log` — the default-built 12-cycle run that caught
  both the 159 pt and 27 pt variants;
- `repro-minimal-app.log`, `repro-mixed-app.log` — the app-side `settings.geometry` records,
  including `page="general laid_out=true predisplayed=true cards=0 … rows=7/7"`.

The ledger row is `REG-T105-1` in [regressions.md](regressions.md). Audit references: 01-F1/F2,
12-F1, 09 §(layout_next_pane), and [synthesis §4](audit/2026-12/00-SYNTHESIS.md).
