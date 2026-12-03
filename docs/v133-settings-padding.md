# v1.3.3 Settings top padding regression (#84)

Status: fixed on `fix/v133-padding`, live-verified on the isolated-data Mac gate (2026-12-03).
Target8 (band geometry) passed in all four audit points on the certification run. The gate still
failed unrelated performance ceilings on a loaded Mac (Discord renderer + analytics active, load
3.2-4.6): target2 commit 11-13 ms vs 10, target3 sidebar_header 4088 us vs 4000, target5 General
0.50 % vs 0.1 %. Those are pre-existing/interaction measurements, not layout.

## Symptom (user screenshot, preview `21cc51b`)

The Settings panel lost its titlebar band:

- the 36 pt logo and "Glance" sat under the red/yellow/green buttons;
- the page title "General" was at the window top edge instead of 40 pt down;
- the rest of the page was correspondingly 32 pt too high (the band height).

## Cause

Settings is a titled non-activating `NSPanel` with
`NSWindowStyleMask::FullSizeContentView` (`make_settings_window`). A full-size content view spans
the whole window frame, including the titlebar, so:

- `window.contentView().topAnchor` is the window's top edge, under the traffic lights;
- `window.contentLayoutGuide().topAnchor` is the `contentLayoutRect` top, below the titlebar.

v1.3.2 built the layout against `contentLayoutGuide` (`97e6ae7`,
`crates/glance-macos/src/settings_window.rs`), and the audited prototype measured
`band = 32`, `page.top = guide.top + 8 = 40` (`notes/native-settings-proto.md`, 720x500 and
860x620).

The #84 redesign (`2710cab`, "Constrain to the container view, not the window's content layout
guide") deleted the guide lookup and set:

```rust
let content_top: Retained<NSLayoutYAxisAnchor> = content.topAnchor();
let content_bottom: Retained<NSLayoutYAxisAnchor> = content.bottomAnchor();
```

The comment there blamed guide constraints for a post-show resize to the pane's fitting width.
That was not the guide: the same resize happened on v1.3.2 with the guide, and the actual cause
was the page document's priority-500 `== 760` width cap
(`docs/settings-redesign-status.md`, target 4). Removing the cap fixed it.

The staged build is not the cause either: the window is created before `orderFront`, but the
style mask and `contentLayoutRect` exist from `initWithContentRect:styleMask:...`, which is how
the v1.3.2 build used the guide pre-show. Frame-based pane scrolls copy the constrained
placeholder scroll's frame and keep fixed top/bottom margins with `ViewHeightSizable`, so they
follow the guide-derived band on resize.

## Fix

- `content_layout_anchors(window)` reads `contentLayoutGuide` and returns its top/bottom
  anchors. `build_sidebar_header` and `build_detail` pin the sidebar stack, page scroll and bar
  hairline to those anchors (`+8` for content, `guide.top` for the hairline). There is no
  titlebar-height constant; AppKit updates the guide on resize and titlebar changes.
- Sidebar footer: removed "Native Metal". Settings is native AppKit and creates no Metal device,
  so the line was false. The phase label remains.

## Gate assertions (`target8`)

`gate_layout_audit(tag, capture)` measures the live panel in content coordinates and fails the
gate on any miss:

- band comes from `contentLayoutRect`; band height > 20 pt and top at the content top;
- no traffic-light rect (close/minimize/zoom) intersects a content-bearing view
  (labels, logo, image, toggle, buttons, popup, segmented control, slider, bar, preview,
  nav/sidebar row, box);
- page title top >= band top - 8 (i.e. band + 8 from the window top);
- first sidebar table row top >= 52 pt from the window top;
- page leading and trailing padding == 24 pt relative to the detail panel;
- scrolled: clip top <= band top - 8, bar hairline visible, document taller than the clip;
- window capture of our own theme frame (traffic lights included) at open and at 860x620.

The gate runs the audit at open, after scrolling to the bottom, after resizing to 860x620, and
back to 720x500. A failed capture or any geometry miss is appended to `GATE fail=...` and fails
the gate.

## Evidence

Linux cross-check (same code path compiled for the Mac target):
`cargo check -p glance-macos --target aarch64-apple-darwin` and
`cargo check -p glance-app --target aarch64-apple-darwin` pass.

Live Mac run (`scripts/gate-settings.sh`, isolated data root, .dev gate bundle, 2026-12-03),
capture `/tmp/glance-settings-layout-open.png`:

```
tag=open        content=720x500 band_top=468 band_height=32 page_top_gap=8.0
                pad_left=24.0 pad_right=24.0 first_row_top=111.0 title_top_gap=8.0
                lights y=477..491 (14 pt each) content_views=50
tag=scrolled    content=720x500 band_top=468 band_height=32 page_top_gap=8.0
                doc_height=559 clip_height=444
tag=resized      content=860x620 band_top=588 band_height=32 page_top_gap=8.0
                pad_left=24.0 pad_right=24.0 first_row_top=111.0 title_top_gap=8.0
tag=resized-back content=720x500 band_top=468 band_height=32 page_top_gap=8.0
```

No traffic-light/content intersection, and the window capture shows the logo 40 pt down, the
page title 40 pt down, 24 pt page padding and only the phase label in the sidebar footer.
The audit reported `failures=0` at all four points on the certification run. A second run under
load 3.2-4.6 also reported `failures=0` for target8 and failed only unrelated interaction
ceilings (target2 commit 13 ms / visible 18 ms, target3 sidebar_header 4088 us, target5 General
0.50 %).
