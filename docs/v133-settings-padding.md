# v1.3.3 Settings top padding regression (#84)

Status: fixed on `fix/v133-padding`; live Mac gate run pending (isolation fix at `7ec41e5`
must be merged first, and every run must use an isolated data root).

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

- Linux cross-check (same code path compiled for the Mac target):
  `cargo check -p glance-macos --target aarch64-apple-darwin` and
  `cargo check -p glance-app --target aarch64-apple-darwin` pass.
- Mac live evidence: pending the isolated-data-run gate.
