//! Live macOS proof that the native elapsed/seek layer is a tiny pass-through layer.
//!
//! `harness = false`, main thread, a throwaway transparent window. No Glance app is launched and
//! no real overlay panel is touched. Proves: install, sixteen plain sublayers (no Metal), `hitTest:`
//! transparent, text/progress updates, hide/show, bounded memory across repeated updates, and
//! that a flipped content view (winit's `WinitView`) places the row at `row.y` while an
//! unflipped parent keeps the bottom-up conversion.

// REG-007, REG-008: see docs/regressions.md
#[cfg(target_os = "macos")]
mod flipped_parent {
    use objc2::rc::Retained;
    use objc2::runtime::NSObjectProtocol;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::NSView;
    use objc2_foundation::NSRect;

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceFlippedTestParentView"]
        #[ivars = ()]
        pub(super) struct FlippedTestParentView;

        unsafe impl NSObjectProtocol for FlippedTestParentView {}

        impl FlippedTestParentView {
            /// Mirrors winit's `WinitView` content view: top-left origin, y grows downward.
            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                true
            }
        }
    );

    impl FlippedTestParentView {
        pub(super) fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(());
            // SAFETY: `NSView`'s designated initializer runs on a freshly allocated subclass
            // whose ivars were initialized through `set_ivars`.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::display::Rect;
    use glance_core::media_time::{
        CompactMediaGeometry, CompactMediaTimeStyle, CompactSynth, MediaTimeFrame,
        MediaTimeGeometry, MediaTimeStyle, MediaTimeUpdate, RgbaSrgb, UNKNOWN_MEDIA_TIME_TEXT,
        compact_time_row_layout,
    };
    use glance_macos::media_time::{
        apply_media_time_update, capture_media_time_overlay_png, clear_media_time_overlay,
        install_media_time_overlay, media_time_overlay_frame,
        media_time_overlay_hit_test_is_transparent, media_time_overlay_screen_frame,
        media_time_overlay_snapshot, media_time_overlay_stats, media_time_overlay_sublayer_count,
        media_time_overlay_sublayer_frames, test_window,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSWindow;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    const PARENT_W: f64 = 680.0;
    const PARENT_H: f64 = 220.0;
    const ROW_Y: f32 = 120.0;
    const ROW_H: f32 = 14.0;

    fn compact_time_geometry(
        elapsed: &str,
        duration: &str,
        duration_secs: f64,
    ) -> CompactMediaGeometry {
        let time = compact_time_row_layout(
            227.0,
            13.06,
            11.88,
            elapsed,
            Some(duration),
            duration_secs,
            75.5,
        );
        CompactMediaGeometry::from_pill_parts(Rect::new(128.0, 12.5, 11.5, 13.0), time)
    }

    fn assert_rgba(actual: [f32; 4], expected: [f32; 4], label: &str) {
        for (index, (got, want)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (got - want).abs() < 1e-3,
                "{label}: rgba channel {index} mismatch: got {actual:?}, expected {expected:?}"
            );
        }
    }

    let window: objc2::rc::Retained<NSWindow> = test_window(NSRect::new(
        NSPoint::new(80.0, 80.0),
        NSSize::new(PARENT_W, PARENT_H),
    ))
    .expect("live test window");
    let number = u32::try_from(window.windowNumber())
        .ok()
        .filter(|number| *number != 0)
        .expect("test window must have a CGWindowID");

    assert!(
        install_media_time_overlay(Some(number)),
        "native layer must install on the panel content view"
    );
    assert_eq!(
        media_time_overlay_sublayer_count(),
        16,
        "native layer is three text layers (elapsed, compact slash, duration), eight elapsed \
         glyph slots, a fill, a thumb and three synth bars"
    );
    assert!(
        media_time_overlay_hit_test_is_transparent(),
        "native layer must never intercept the Rune seek drag"
    );

    let style = MediaTimeStyle::default();
    let geometry = MediaTimeGeometry::from_scrubber_row(
        Rect::new(180.0, 120.0, 253.0, 14.0),
        188.0,
        26.0,
        3.0,
    );

    let frame = |elapsed: f64, progress: f32| MediaTimeFrame {
        elapsed_secs: elapsed,
        duration_secs: 243.0,
        progress,
        elapsed_known: true,
        duration_known: true,
        elapsed_text: glance_core::media::format_media_time(elapsed),
        duration_text: "4:03".into(),
        playing: true,
        playback_rate: 1.0,
    };

    let shown = apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: frame(9.0, 9.0 / 243.0),
    });
    assert!(shown, "installed layer must accept the first frame");
    let snapshot = media_time_overlay_snapshot().expect("snapshot after show");
    assert!(snapshot.visible && !snapshot.hidden);
    assert_eq!(snapshot.elapsed, "0:09");
    assert_eq!(snapshot.duration, "4:03");
    assert!(
        snapshot.slash_hidden,
        "expanded mode never draws the compact slash"
    );
    assert_eq!(snapshot.sublayers, 16);
    let native_png = std::env::temp_dir().join("glance-native-media-time-qa.png");
    assert!(
        capture_media_time_overlay_png(native_png.to_str().expect("utf8 native png path")),
        "native layer must be capturable for baseline QA"
    );
    // Baseline QA: the native labels use a 12 pt line centred in the 14 pt Rune scrubber row
    // (Rune lays the 9.5/500 text box at y+1.07, 11.88 high), and both labels stay inside the
    // fixed 26 pt time columns.
    assert_eq!(snapshot.font_size, 9.5);
    for (frame, expected_x) in [
        (snapshot.elapsed_frame, 0.0_f32),
        (snapshot.duration_frame, 227.0_f32),
    ] {
        assert!((frame[0] - expected_x).abs() < 1e-4, "label x: {frame:?}");
        assert!((frame[1] - 1.0).abs() < 1e-4, "label y: {frame:?}");
        assert!((frame[2] - 26.0).abs() < 1e-4, "label width: {frame:?}");
        assert!((frame[3] - 12.0).abs() < 1e-4, "label height: {frame:?}");
    }

    // Resync to the real playback position, exactly the ticket's 0:09 -> 0:36 case.
    assert!(apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: frame(36.0, 36.0 / 243.0),
    }));
    let snapshot = media_time_overlay_snapshot().expect("snapshot after resync");
    assert_eq!(snapshot.elapsed, "0:36");
    assert!((snapshot.progress - 36.0 / 243.0).abs() < 1e-6);

    // Thumb geometry (#37 P1-3): at 40% the 8 pt thumb must sit at local
    // 32.5 + 188*0.4 - 4 = 103.7, inside the 188 pt track and clear of the 26 pt elapsed label.
    assert!(apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: frame(97.2, 0.4),
    }));
    let [elapsed_box, _duration_box, fill_box, thumb_box] =
        media_time_overlay_sublayer_frames().expect("sublayer frames");
    let track_offset = 212.5 - 180.0;
    assert!(
        (thumb_box.origin.x - 103.7).abs() < 0.01,
        "thumb x must include the track offset: {thumb_box:?}"
    );
    assert!(
        (thumb_box.origin.x - (track_offset + 188.0 * 0.4 - 8.0 * 0.5)).abs() < 0.01,
        "thumb is centered on the 40% fill end: {thumb_box:?}"
    );
    assert!(
        thumb_box.origin.x >= fill_box.origin.x,
        "thumb must start at/after the fill: fill={fill_box:?} thumb={thumb_box:?}"
    );
    assert!(
        thumb_box.origin.x + thumb_box.size.width <= track_offset + 188.0 + 0.01,
        "thumb must stay inside the track: fill={fill_box:?} thumb={thumb_box:?}"
    );
    assert!(
        thumb_box.origin.x > elapsed_box.origin.x + elapsed_box.size.width,
        "thumb must not overlap the elapsed label: elapsed={elapsed_box:?} thumb={thumb_box:?}"
    );
    let thumb_png = std::env::temp_dir().join("glance-native-media-time-thumb-40.png");
    assert!(
        capture_media_time_overlay_png(thumb_png.to_str().expect("utf8 thumb png path")),
        "native thumb must be capturable at 40%"
    );

    // Unknown elapsed (#52 review): a metadata-only frame has no position anchor. It must show
    // "–:––" with the real duration and an empty/hidden fill, never a fabricated 0:00.
    let unknown = MediaTimeFrame {
        elapsed_secs: 0.0,
        duration_secs: 243.0,
        progress: 0.0,
        elapsed_known: false,
        duration_known: true,
        elapsed_text: UNKNOWN_MEDIA_TIME_TEXT.into(),
        duration_text: "4:03".into(),
        playing: true,
        playback_rate: 1.0,
    };
    assert!(apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: unknown.clone(),
    }));
    let snapshot = media_time_overlay_snapshot().expect("snapshot after unknown elapsed");
    assert_eq!(snapshot.elapsed, UNKNOWN_MEDIA_TIME_TEXT);
    assert_eq!(snapshot.duration, "4:03");
    assert_eq!(snapshot.progress, 0.0);
    assert!(
        snapshot.fill_hidden && snapshot.thumb_hidden,
        "an unknown position must not paint a seek fill or thumb"
    );
    assert_eq!(
        snapshot.elapsed_alignment, "left",
        "the expanded elapsed label stays left-aligned"
    );

    // Expanded/compact mode switches must re-apply the other mode's style (#52 review items
    // 5/6): the shared elapsed/duration layers keep the compact font/colour/alignment unless
    // each switch invalidates the style cache.
    let compact_swatch = CompactMediaTimeStyle {
        font_size: 8.5,
        elapsed_color: RgbaSrgb::new(0.2, 0.4, 0.6, 1.0),
        ..CompactMediaTimeStyle::default()
    };
    let expanded_elapsed_color = style.elapsed_color;
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_swatch.clone(),
        geometry: compact_time_geometry("0:36", "4:03", 243.0),
        frame: frame(36.0, 36.0 / 243.0),
        synth: CompactSynth::for_track("am-42", true, false),
        time_visible: true,
        opacity: 1.0,
    }));
    let snapshot = media_time_overlay_snapshot().expect("compact swatch snapshot");
    assert_eq!(snapshot.font_size, 8.5);
    assert_eq!(
        snapshot.elapsed_alignment, "right",
        "the compact elapsed label is right-aligned like Rune `.align(End)`"
    );
    assert_rgba(
        snapshot.elapsed_color,
        [0.2, 0.4, 0.6, 1.0],
        "compact elapsed colour",
    );

    assert!(apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: frame(36.0, 36.0 / 243.0),
    }));
    let snapshot = media_time_overlay_snapshot().expect("expanded after compact");
    assert_eq!(
        snapshot.font_size, 9.5,
        "switching back to expanded must restore its font"
    );
    assert_eq!(snapshot.elapsed_alignment, "left");
    assert!(
        !snapshot.elapsed_hidden && snapshot.visible_glyphs == 0,
        "expanded mode must own the text layer after a compact glyph frame"
    );
    assert_rgba(
        snapshot.elapsed_color,
        [
            expanded_elapsed_color.r,
            expanded_elapsed_color.g,
            expanded_elapsed_color.b,
            expanded_elapsed_color.a,
        ],
        "expanded elapsed colour after compact",
    );

    // #82: `hide()` resets the mode flag. It must also clear the compact glyph slots, or the
    // next expanded apply early-returns and the compact clock paints over the seek row.
    let hour_frame = MediaTimeFrame {
        elapsed_secs: 4_000.0,
        duration_secs: 5_316.0,
        progress: 4_000.0 / 5_316.0,
        elapsed_known: true,
        duration_known: true,
        elapsed_text: glance_core::media::format_media_time(4_000.0),
        duration_text: glance_core::media::format_media_time(5_316.0),
        playing: true,
        playback_rate: 1.0,
    };
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: CompactMediaTimeStyle::default(),
        geometry: compact_time_geometry("1:06:40", "1:28:36", 5_316.0),
        frame: hour_frame.clone(),
        synth: CompactSynth::for_track("am-42", true, false),
        time_visible: true,
        opacity: 1.0,
    }));
    let compact_hour = media_time_overlay_snapshot().expect("compact hour frame");
    assert!(compact_hour.elapsed_hidden, "compact glyphs own the clock");
    assert!(compact_hour.visible_glyphs >= 7);
    assert!(apply_media_time_update(MediaTimeUpdate::Hide));
    assert!(apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: hour_frame,
    }));
    let restored = media_time_overlay_snapshot().expect("expanded after hide");
    assert!(
        !restored.elapsed_hidden && restored.visible_glyphs == 0,
        "hide must reset the compact glyph layers before the next expanded apply"
    );

    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_swatch,
        geometry: compact_time_geometry("0:36", "4:03", 243.0),
        frame: frame(37.0, 37.0 / 243.0),
        synth: CompactSynth::for_track("am-42", true, false),
        time_visible: true,
        opacity: 1.0,
    }));
    let snapshot = media_time_overlay_snapshot().expect("compact again");
    assert_eq!(
        snapshot.font_size, 8.5,
        "switching back to compact must restore its font"
    );
    assert_eq!(snapshot.elapsed_alignment, "right");
    assert_rgba(
        snapshot.elapsed_color,
        [0.2, 0.4, 0.6, 1.0],
        "compact elapsed colour",
    );

    // Repeated 1 Hz updates stay tiny; no Metal drawable or offscreen layer is created.
    let before = procwatch::snapshot().unwrap_or_default();
    for second in 0..200u32 {
        let elapsed = 36.0 + f64::from(second);
        assert!(apply_media_time_update(MediaTimeUpdate::Show {
            style: style.clone(),
            geometry,
            frame: frame(elapsed, (elapsed / 243.0) as f32),
        }));
    }
    let after = procwatch::snapshot().unwrap_or_default();
    let delta_mb = (after.footprint as f64 - before.footprint as f64) / (1024.0 * 1024.0);
    assert!(
        delta_mb < 8.0,
        "200 native updates must not grow the process by more than 8 MB: {delta_mb:+.2} MB"
    );
    let stats = media_time_overlay_stats();
    assert!(stats.updates >= 202, "all native frames counted: {stats:?}");
    assert!(stats.visible);

    // Hide is free and idempotent: the Rune card keeps its own static pixels while collapsed.
    assert!(apply_media_time_update(MediaTimeUpdate::Hide));
    let snapshot = media_time_overlay_snapshot().expect("snapshot after hide");
    assert!(snapshot.hidden && !snapshot.visible);
    let stats = media_time_overlay_stats();
    assert!(!stats.visible);
    assert!(stats.hides >= 1);

    // Unflipped control: the default `NSWindow` content view is bottom-up, so the row's bottom
    // edge is measured from the parent's bottom edge (220 - 120 - 14 = 86).
    let frame_in_parent = media_time_overlay_frame().expect("installed view frame");
    let bottom_up_y = PARENT_H - f64::from(ROW_Y + ROW_H);
    assert!(
        (frame_in_parent.origin.y - bottom_up_y).abs() < 0.5,
        "unflipped parent must keep the bottom-up frame: {frame_in_parent:?}"
    );

    // Flipped parent, as in winit's `WinitView` content view: the native row must use `row.y`
    // directly and land on the same physical screen rect as the unflipped conversion.
    let mtm = MainThreadMarker::new().expect("live test runs on the main thread");
    let flipped = crate::flipped_parent::FlippedTestParentView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PARENT_W, PARENT_H)),
    );
    assert!(
        flipped.isFlipped(),
        "test parent must report a flipped coordinate system"
    );
    window.setContentView(Some(&flipped));
    assert!(
        install_media_time_overlay(Some(number)),
        "native layer must install on the flipped content view"
    );
    assert!(apply_media_time_update(MediaTimeUpdate::Show {
        style: style.clone(),
        geometry,
        frame: frame(36.0, 36.0 / 243.0),
    }));
    let flipped_frame = media_time_overlay_frame().expect("flipped view frame");
    assert!(
        (flipped_frame.origin.y - f64::from(ROW_Y)).abs() < 0.5,
        "flipped parent must place the row at row.y: {flipped_frame:?}"
    );
    assert!(
        (flipped_frame.origin.x - 180.0).abs() < 0.5,
        "row x is unchanged: {flipped_frame:?}"
    );
    assert!(
        (flipped_frame.origin.y - bottom_up_y).abs() > 1.0,
        "flipped parent must not use the unflipped formula: {flipped_frame:?}"
    );
    let screen = media_time_overlay_screen_frame().expect("on-screen frame");
    let row_screen_top = window.frame().origin.y + PARENT_H - f64::from(ROW_Y);
    let actual_screen_top = screen.origin.y + screen.size.height;
    assert!(
        (actual_screen_top - row_screen_top).abs() < 0.5,
        "row top must be row.y below the content top: screen={screen:?} expected_top={row_screen_top}"
    );

    // Compact left wing (#54): the same native view carries the two labels and the three
    // window-server synth bars; no Metal layer is ever created.
    let compact_style = CompactMediaTimeStyle::default();
    let compact_geometry = compact_time_geometry("0:36", "4:03", 243.0);
    let playing_synth = CompactSynth::for_track("am-42", true, false);
    // Start at the dormant 44 pt overlay height, show the compact pill, then resize the parent
    // through 44 -> 52 -> 220 -> 52 pt (the exact warm -> compact -> expanded -> compact panel
    // resize sequence). Without empty autoresizing, ViewHeightSizable stretches the view from
    // 13 pt to 21 pt on 44 -> 52 (dropping the bottom-aligned bars & timer to the floor of the
    // pill) and squashes it to 0 pt on 220 -> 52 (pinning them to the ceiling).
    flipped.setFrameSize(NSSize::new(PARENT_W, 44.0));
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_style.clone(),
        geometry: compact_geometry,
        frame: frame(36.0, 36.0 / 243.0),
        synth: playing_synth,
        time_visible: true,
        opacity: 1.0,
    }));
    let expected_row = compact_geometry.native_frame();
    for height in [52.0_f64, 220.0, 52.0] {
        flipped.setFrameSize(NSSize::new(PARENT_W, height));
        let after_resize = media_time_overlay_frame().expect("compact frame after parent resize");
        assert!(
            (after_resize.origin.y - f64::from(expected_row.y)).abs() < 0.01
                && (after_resize.size.height - f64::from(expected_row.height)).abs() < 0.01,
            "parent resize to height {height} must not drift compact row frame: got {after_resize:?}, expected y={} h={}",
            expected_row.y,
            expected_row.height
        );
    }
    flipped.setFrameSize(NSSize::new(PARENT_W, PARENT_H));
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_style.clone(),
        geometry: compact_geometry,
        frame: frame(36.0, 36.0 / 243.0),
        synth: playing_synth,
        time_visible: true,
        opacity: 1.0,
    }));
    let snapshot = media_time_overlay_snapshot().expect("compact snapshot");
    assert!(snapshot.visible && !snapshot.hidden && snapshot.compact);
    assert_eq!(snapshot.slash_string, "/");
    assert!(
        !snapshot.slash_hidden,
        "the native layer owns the compact slash"
    );
    assert!(
        snapshot.slash_frame[0] >= snapshot.elapsed_frame[0] + snapshot.elapsed_frame[2] - 0.01,
        "slash follows the elapsed box: elapsed {:?} slash {:?}",
        snapshot.elapsed_frame,
        snapshot.slash_frame
    );
    assert!(
        snapshot.slash_frame[0] + snapshot.slash_frame[2] <= snapshot.duration_frame[0] + 0.01,
        "slash precedes the duration box: slash {:?} duration {:?}",
        snapshot.slash_frame,
        snapshot.duration_frame
    );
    assert!(
        (snapshot.slash_frame[1] - snapshot.duration_frame[1]).abs() < 0.01
            && (snapshot.slash_frame[3] - snapshot.duration_frame[3]).abs() < 0.01,
        "slash and duration share one baseline: slash {:?} duration {:?}",
        snapshot.slash_frame,
        snapshot.duration_frame
    );
    let compact_png = std::env::temp_dir().join("glance-compact-label-qa.png");
    assert!(
        capture_media_time_overlay_png(compact_png.to_str().expect("utf8 compact png path")),
        "compact native label must be capturable for visual QA"
    );
    assert_eq!(snapshot.elapsed, "0:36");
    assert_eq!(snapshot.duration, "4:03");
    assert_eq!(
        snapshot.elapsed_alignment, "right",
        "the compact elapsed label is right-aligned like Rune `.align(End)`"
    );
    assert_rgba(
        snapshot.bar_color,
        [
            compact_style.bar_color.r,
            compact_style.bar_color.g,
            compact_style.bar_color.b,
            compact_style.bar_color.a,
        ],
        "playing bar colour",
    );
    assert_eq!(
        snapshot.sublayers, 16,
        "elapsed/slash/duration + fill/thumb + 3 bars, fixed"
    );
    assert_eq!(
        snapshot.animating_bars, 3,
        "all three compact bars run a window-server animation"
    );
    for bar in snapshot.bar_frames {
        assert!((bar[2] - 2.5).abs() < 1e-4, "bar width: {bar:?}");
        assert!(
            bar[3] > 0.0 && bar[3] <= 13.0,
            "the animated scale keeps the bar inside its 13 pt column: {bar:?}"
        );
        assert!(
            bar[0] >= -0.01 && bar[0] + bar[2] <= 13.01,
            "bar inside spectrum: {bar:?}"
        );
    }
    let seeded_heights: Vec<f32> = snapshot.bar_frames.iter().map(|bar| bar[3]).collect();
    assert!(
        seeded_heights.iter().any(|height| *height > 4.0),
        "the track-seeded chord must be visible in the initial scales: {seeded_heights:?}"
    );
    let stats = media_time_overlay_stats();
    assert!(stats.compact);
    assert_eq!(stats.synth_animating, 3);

    // Repeated label ticks pass the same synth and must not restart or stack animations.
    for second in 0..100u32 {
        let elapsed = 36.0 + f64::from(second);
        assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
            style: compact_style.clone(),
            geometry: compact_geometry,
            frame: frame(elapsed, (elapsed / 243.0) as f32),
            synth: playing_synth,
            time_visible: true,
            opacity: 1.0,
        }));
    }
    let snapshot = media_time_overlay_snapshot().expect("compact after ticks");
    assert_eq!(snapshot.sublayers, 16, "no layer leak across label ticks");
    assert_eq!(
        snapshot.animating_bars, 3,
        "one loop per bar, never stacked"
    );

    // Unknown elapsed in the compact left wing: "–:––" for elapsed, the real duration still
    // visible, and no fill/thumb painted over the bars.
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_style.clone(),
        geometry: compact_geometry,
        frame: unknown.clone(),
        synth: playing_synth,
        time_visible: true,
        opacity: 1.0,
    }));
    let snapshot = media_time_overlay_snapshot().expect("compact unknown elapsed");
    assert!(snapshot.compact);
    assert_eq!(snapshot.elapsed, UNKNOWN_MEDIA_TIME_TEXT);
    assert_eq!(snapshot.duration, "4:03");
    assert_eq!(snapshot.progress, 0.0);
    assert!(snapshot.fill_hidden && snapshot.thumb_hidden);
    assert_eq!(snapshot.elapsed_alignment, "right");

    // Reduce Motion shows the same chord as static bars.
    let reduced = CompactSynth::for_track("am-42", true, true);
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_style.clone(),
        geometry: compact_geometry,
        frame: frame(136.0, 136.0 / 243.0),
        synth: reduced,
        time_visible: true,
        opacity: 1.0,
    }));
    let snapshot = media_time_overlay_snapshot().expect("reduced compact snapshot");
    assert_eq!(snapshot.animating_bars, 0, "Reduce Motion stops the loop");
    assert_eq!(media_time_overlay_stats().synth_animating, 0);
    assert_rgba(
        snapshot.bar_color,
        [
            compact_style.bar_color.r,
            compact_style.bar_color.g,
            compact_style.bar_color.b,
            compact_style.bar_color.a,
        ],
        "a playing track keeps the accent bars under Reduce Motion",
    );

    // Pause removes the loop and keeps the frozen labels visible for one frame.
    let paused = CompactSynth::for_track("am-42", false, false);
    assert!(apply_media_time_update(MediaTimeUpdate::ShowCompact {
        style: compact_style.clone(),
        geometry: compact_geometry,
        frame: MediaTimeFrame {
            elapsed_secs: 136.0,
            duration_secs: 243.0,
            progress: 136.0 / 243.0,
            elapsed_known: true,
            duration_known: true,
            elapsed_text: "2:16".into(),
            duration_text: "4:03".into(),
            playing: false,
            playback_rate: 1.0,
        },
        synth: paused,
        time_visible: true,
        opacity: 1.0,
    }));
    let snapshot = media_time_overlay_snapshot().expect("paused compact snapshot");
    assert_eq!(snapshot.animating_bars, 0);
    assert_eq!(snapshot.elapsed, "2:16");
    assert_rgba(
        snapshot.bar_color,
        [
            compact_style.paused_bar_color.r,
            compact_style.paused_bar_color.g,
            compact_style.paused_bar_color.b,
            compact_style.paused_bar_color.a,
        ],
        "paused bars use the style's dimmed paused-bar ink",
    );

    // Hide detaches the loop and the layer; no animation survives a parked panel.
    assert!(apply_media_time_update(MediaTimeUpdate::Hide));
    let snapshot = media_time_overlay_snapshot().expect("hidden compact snapshot");
    assert!(snapshot.hidden && !snapshot.compact);
    assert_eq!(
        snapshot.animating_bars, 0,
        "hide removes every bar animation"
    );
    assert_eq!(
        snapshot.sublayers, 16,
        "hide never removes the fixed layers"
    );
    let stats = media_time_overlay_stats();
    assert!(!stats.compact);
    assert_eq!(stats.synth_animating, 0);

    clear_media_time_overlay();
    window.close();
    eprintln!(
        "media_time_overlay_live OK: sublayers=7 hit_test_transparent=true updates={} delta_mb={delta_mb:+.2} font_size={:.1} label_line=12pt flipped_frame_y={:.1} screen_top={actual_screen_top:.1} thumb_x={:.1} thumb_png={}",
        stats.updates,
        snapshot.font_size,
        flipped_frame.origin.y,
        thumb_box.origin.x,
        thumb_png.display()
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
