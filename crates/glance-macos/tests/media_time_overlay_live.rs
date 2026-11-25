//! Live macOS proof that the native elapsed/seek layer is a tiny pass-through layer.
//!
//! `harness = false`, main thread, a throwaway transparent window. No Glance app is launched and
//! no real overlay panel is touched. Proves: install, four plain sublayers (no Metal), `hitTest:`
//! transparent, text/progress updates, hide/show, and bounded memory across repeated updates.

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::display::Rect;
    use glance_core::media_time::{
        MediaTimeFrame, MediaTimeGeometry, MediaTimeStyle, MediaTimeUpdate,
    };
    use glance_macos::media_time::{
        apply_media_time_update, capture_media_time_overlay_png, clear_media_time_overlay,
        install_media_time_overlay, media_time_overlay_hit_test_is_transparent,
        media_time_overlay_snapshot, media_time_overlay_stats, media_time_overlay_sublayer_count,
        test_window,
    };
    use objc2_app_kit::NSWindow;

    let window: objc2::rc::Retained<NSWindow> = test_window(objc2_foundation::NSRect::new(
        objc2_foundation::NSPoint::new(80.0, 80.0),
        objc2_foundation::NSSize::new(680.0, 220.0),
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
        4,
        "native layer is exactly two text layers, a fill and a thumb"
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
        elapsed_text: glance_core::media::format_media_time(elapsed),
        duration_text: "4:03".into(),
        playing: true,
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
    assert_eq!(snapshot.sublayers, 4);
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

    clear_media_time_overlay();
    window.close();
    eprintln!(
        "media_time_overlay_live OK: sublayers=4 hit_test_transparent=true updates={} delta_mb={delta_mb:+.2} font_size={:.1} label_line=12pt",
        stats.updates, snapshot.font_size,
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
