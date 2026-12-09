//! #82 item 1 live parity: hour-plus media labels and the real passive hover path.
//!
//! The app is our own build; the test captures only its own overlay window through the
//! compositor and injects pointer samples through the product's passive tracker. It never
//! moves the real cursor, posts global events, or touches another app.

#![cfg(target_os = "macos")]

// REG-010: see docs/regressions.md
use std::path::PathBuf;
use std::time::Duration;

use glance_e2e::live::LiveAppDriver;
use glance_e2e::{
    MediaProvider, MediaTrack, NotchDriver, NotchPhase, PlatformEvent, PlaybackState, RepeatMode,
};
use image::RgbaImage;

const HOUR_TRACK_SECS: f64 = 5_316.0;
const HOUR_POSITION_SECS: f64 = 1_335.0;
const TEN_HOURS_SECS: f64 = 36_000.0;
const TEN_HOURS_POSITION_SECS: f64 = 35_999.0;

fn track(duration_secs: f64, position_secs: f64) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: None,
        source_label: "Helium".into(),
        track_id: "hour-long".into(),
        title: "Long video".into(),
        artist: "Channel".into(),
        album: String::new(),
        duration_secs,
        position_secs,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

fn output_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("glance-hour-media-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create hour-media output directory");
    dir
}

fn pointer_at_notch(driver: &LiveAppDriver) -> (f64, f64) {
    let frame = driver.window_frame().expect("live overlay frame");
    (frame.0 + frame.2 * 0.5, 20.0)
}

/// Park the synthetic cursor outside the wake/focus band before a scenario starts. The real
/// host cursor must never decide whether hour media begins compact or expands.
fn park_pointer_away(driver: &mut LiveAppDriver) {
    let (x, _) = pointer_at_notch(driver);
    driver.pointer(x, 400.0);
    std::thread::sleep(Duration::from_millis(120));
    driver.refresh_now();
}

fn hover_and_settle(driver: &mut LiveAppDriver) {
    let (x, y) = pointer_at_notch(driver);
    driver.pointer(x, y);
    std::thread::sleep(Duration::from_millis(500));
    driver.refresh_now();
    // The native expanded row follows the grow once the shell settles.
    for _ in 0..12 {
        if driver
            .native_media_time()
            .is_some_and(|native| !native.compact && native.visible)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
        driver.refresh_now();
    }
}

fn ink_bbox(image: &RgbaImage, rect: [f32; 4], scale: f32) -> Option<(u32, u32, u32, u32)> {
    let x0 = (rect[0] * scale).floor().max(0.0) as u32;
    let y0 = (rect[1] * scale).floor().max(0.0) as u32;
    let x1 = ((rect[0] + rect[2]) * scale)
        .ceil()
        .min(image.width() as f32) as u32;
    let y1 = ((rect[1] + rect[3]) * scale)
        .ceil()
        .min(image.height() as f32) as u32;
    let mut bbox: Option<(u32, u32, u32, u32)> = None;
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = image.get_pixel(x, y).0;
            let ink = pixel[0].max(pixel[1]).max(pixel[2]) > 40;
            if !ink {
                continue;
            }
            bbox = Some(match bbox {
                None => (x, y, x, y),
                Some((min_x, min_y, max_x, max_y)) => {
                    (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
                }
            });
        }
    }
    bbox
}

fn frame4(frame: (f64, f64, f64, f64)) -> [f32; 4] {
    [
        frame.0 as f32,
        frame.1 as f32,
        frame.2 as f32,
        frame.3 as f32,
    ]
}

fn glance_ui_gap_points() -> f32 {
    6.0
}

/// Capture the compositor window until the label box contains ink. The native text layer is
/// committed on the main run loop; a capture immediately after the state snapshot can still
/// see the previous (blank) frame on a busy host.
fn capture_until_ink(
    driver: &mut LiveAppDriver,
    path: &PathBuf,
    rect: [f32; 4],
    label: &str,
) -> (RgbaImage, (u32, u32, u32, u32)) {
    for _ in 0..24 {
        driver.capture_window(path.to_str().expect("utf8 capture path"));
        let image = image::open(path)
            .unwrap_or_else(|err| panic!("open {label} capture: {err}"))
            .to_rgba8();
        let scale = image.width() as f32 / 680.0;
        if let Some(bbox) = ink_bbox(&image, rect, scale) {
            return (image, bbox);
        }
        std::thread::sleep(Duration::from_millis(50));
        driver.refresh_now();
    }
    panic!("{label} never rendered ink");
}

fn expected_text_px(text: &str, font_size: f32, scale: f32) -> f32 {
    glance_core::media_time::media_time_text_width(text, font_size) * scale
}

#[test]
fn hour_media_labels_and_hover_work_on_the_real_screen() {
    if std::env::var("GLANCE_E2E_DRIVER").as_deref() != Ok("live") {
        eprintln!("hour_media_live: skipped (GLANCE_E2E_DRIVER != live)");
        return;
    }
    let dir = output_dir();
    let mut driver = LiveAppDriver::with_edge_monitor();
    park_pointer_away(&mut driver);

    // 1. Compact: both labels must be fully drawn in their boxes, not clipped.
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        HOUR_TRACK_SECS,
        HOUR_POSITION_SECS,
    )));
    driver.advance(Duration::from_millis(350));
    assert_eq!(driver.phase(), NotchPhase::CompactPill);
    let compact = driver.native_media_time().expect("compact native snapshot");
    assert_eq!(compact.elapsed, "22:15");
    assert_eq!(compact.duration, "1:28:36");
    assert!(compact.visible && compact.compact);
    assert!(compact.compact_timer_armed);
    let compact_view = frame4(compact.view_frame.expect("compact native view frame"));
    let compact_png = dir.join("compact.png");
    driver.capture_window(compact_png.to_str().expect("utf8 compact path"));
    let compact_image = image::open(&compact_png)
        .expect("open compact capture")
        .to_rgba8();
    let scale = compact_image.width() as f32 / 680.0;
    // Native layer y is bottom-up inside the view; convert to top-down window points.
    let compact_elapsed_top =
        compact_view[1] + compact_view[3] - compact.elapsed_frame[1] - compact.elapsed_frame[3];
    let compact_duration_top =
        compact_view[1] + compact_view[3] - compact.duration_frame[1] - compact.duration_frame[3];
    let compact_elapsed_rect = [
        compact_view[0] + compact.elapsed_frame[0],
        compact_elapsed_top,
        compact.elapsed_frame[2],
        compact.elapsed_frame[3],
    ];
    let compact_duration_rect = [
        compact_view[0] + compact.duration_frame[0],
        compact_duration_top,
        compact.duration_frame[2],
        compact.duration_frame[3],
    ];
    let compact_elapsed_ink =
        ink_bbox(&compact_image, compact_elapsed_rect, scale).expect("compact elapsed ink");
    let compact_duration_ink =
        ink_bbox(&compact_image, compact_duration_rect, scale).expect("compact duration ink");
    let compact_expected = expected_text_px(&compact.duration, compact.font_size, scale);
    let compact_width = (compact_duration_ink.2 - compact_duration_ink.0 + 1) as f32;
    assert!(
        compact_width >= compact_expected * 0.88,
        "compact duration is clipped: ink {compact_width} vs expected {compact_expected} at {} pt",
        compact.font_size
    );
    let elapsed_expected = expected_text_px(&compact.elapsed, compact.font_size, scale);
    let elapsed_width = (compact_elapsed_ink.2 - compact_elapsed_ink.0 + 1) as f32;
    assert!(
        elapsed_width >= elapsed_expected * 0.88,
        "compact elapsed is clipped: ink {elapsed_width} vs expected {elapsed_expected}"
    );
    assert!(
        compact.elapsed_hidden && compact.visible_glyphs >= 5,
        "the compact clock must use its glyph slots"
    );
    assert!(
        compact_duration_ink.0 > compact_elapsed_ink.2,
        "compact elapsed/duration ink overlap: {compact_elapsed_ink:?} / {compact_duration_ink:?}"
    );

    // 2. Hover through the real passive monitor: the notch must reveal.
    hover_and_settle(&mut driver);
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);
    let edge = driver.edge_monitor().expect("edge monitor snapshot");
    assert!(!edge.enabled, "expanded notch parks the passive monitor");
    let expanded = driver
        .native_media_time()
        .expect("expanded native snapshot");
    assert_eq!(expanded.duration, "1:28:36");
    assert!(!expanded.compact && expanded.visible);
    assert_eq!(expanded.elapsed_string, "22:15");
    assert_eq!(expanded.duration_string, "1:28:36");
    assert!(
        !expanded.elapsed_hidden && expanded.visible_glyphs == 0,
        "expanded row must restore its text layer after the compact glyph clock"
    );
    let expanded_view = frame4(expanded.view_frame.expect("expanded native view frame"));
    let expanded_png = dir.join("expanded.png");
    driver.capture_native_media_time(dir.join("expanded-native.png").to_str().expect("utf8"));
    let elapsed_top =
        expanded_view[1] + expanded_view[3] - expanded.elapsed_frame[1] - expanded.elapsed_frame[3];
    let elapsed_rect = [
        expanded_view[0] + expanded.elapsed_frame[0],
        elapsed_top,
        expanded.elapsed_frame[2],
        expanded.elapsed_frame[3],
    ];
    let (expanded_image, elapsed_ink) =
        capture_until_ink(&mut driver, &expanded_png, elapsed_rect, "expanded elapsed");
    let scale = expanded_image.width() as f32 / 680.0;
    let elapsed_width = (elapsed_ink.2 - elapsed_ink.0 + 1) as f32;
    let elapsed_expected = expected_text_px(&expanded.elapsed, expanded.font_size, scale);
    assert!(
        elapsed_width >= elapsed_expected * 0.88,
        "expanded elapsed is blank/clipped after the compact switch: ink {elapsed_width} vs {elapsed_expected}"
    );

    let duration_top = expanded_view[1] + expanded_view[3]
        - expanded.duration_frame[1]
        - expanded.duration_frame[3];
    let duration_rect = [
        expanded_view[0] + expanded.duration_frame[0],
        duration_top,
        expanded.duration_frame[2],
        expanded.duration_frame[3],
    ];
    let duration_ink =
        ink_bbox(&expanded_image, duration_rect, scale).expect("expanded duration ink");
    let expected = expected_text_px(&expanded.duration, expanded.font_size, scale);
    let width = (duration_ink.2 - duration_ink.0 + 1) as f32;
    assert!(
        width >= expected * 0.88,
        "expanded duration is clipped: ink {width} vs expected {expected} at {} pt",
        expanded.font_size
    );
    // The duration must not paint over the panel's right edge: the box's right edge is the
    // player row's right gutter, and the ink stays inside it.
    assert!(
        duration_ink.2 as f32 <= (duration_rect[0] + duration_rect[2]) * scale,
        "duration ink exits its box"
    );

    // Expanded elapsed crosses an hour too: 1:06:40 must end before the shrunken track starts.
    let mut later = track(HOUR_TRACK_SECS, HOUR_POSITION_SECS);
    later.position_secs = 4_000.0;
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(later));
    driver.advance(Duration::from_millis(1_500));
    let elapsed = driver.native_media_time().expect("1:06:40 expanded frame");
    assert_eq!(elapsed.elapsed, "1:06:40");
    assert_eq!(elapsed.elapsed_string, "1:06:40");
    let elapsed_top =
        expanded_view[1] + expanded_view[3] - elapsed.elapsed_frame[1] - elapsed.elapsed_frame[3];
    let elapsed_rect = [
        expanded_view[0] + elapsed.elapsed_frame[0],
        elapsed_top,
        elapsed.elapsed_frame[2],
        elapsed.elapsed_frame[3],
    ];
    let elapsed_png = dir.join("expanded-long-elapsed.png");
    let (elapsed_image, elapsed_ink) =
        capture_until_ink(&mut driver, &elapsed_png, elapsed_rect, "1:06:40 elapsed");
    let scale = elapsed_image.width() as f32 / 680.0;
    let elapsed_width = (elapsed_ink.2 - elapsed_ink.0 + 1) as f32;
    let elapsed_expected = expected_text_px("1:06:40", elapsed.font_size, scale);
    assert!(
        elapsed_width >= elapsed_expected * 0.88,
        "1:06:40 ink {elapsed_width} vs expected {elapsed_expected} (stale capture?)"
    );
    let track_start = expanded_view[0] + elapsed.elapsed_frame[2] + glance_ui_gap_points();
    assert!(
        elapsed_ink.2 as f32 <= track_start * scale - 1.0,
        "1:06:40 ink {:?} overlaps the track start {track_start}",
        elapsed_ink
    );

    // 3. The 10-hour format also fits and keeps the reveal working after the native fallback.
    driver.dispatch(PlatformEvent::MediaPlaybackCleared);
    driver.dispatch(PlatformEvent::ToggleNotch);
    // Park the synthetic cursor outside before the warm-dormant monitor re-arms; otherwise
    // the test intentionally triggers the parked-cursor synthetic reveal.
    let (x, _) = pointer_at_notch(&driver);
    driver.pointer(x, 400.0);
    std::thread::sleep(Duration::from_millis(120));
    driver.advance(Duration::from_millis(900));
    assert_eq!(driver.phase(), NotchPhase::WarmDormant);
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        TEN_HOURS_SECS,
        TEN_HOURS_POSITION_SECS,
    )));
    driver.advance(Duration::from_millis(350));
    let ten = driver.native_media_time().expect("10 h compact snapshot");
    assert_eq!(driver.phase(), NotchPhase::CompactPill);
    assert!(ten.compact);
    assert_eq!(ten.duration, "10:00:00");
    assert!(
        ten.elapsed_hidden && ten.visible_glyphs >= 7,
        "the 10 h compact clock must use glyph slots, not the clipped text layer"
    );
    let ten_png = dir.join("compact-10h.png");
    driver.capture_window(ten_png.to_str().expect("utf8 10 h path"));
    let ten_image = image::open(&ten_png).expect("open 10 h capture").to_rgba8();
    let scale = ten_image.width() as f32 / 680.0;
    let view = frame4(ten.view_frame.expect("10 h native view"));
    let top = view[1] + view[3] - ten.duration_frame[1] - ten.duration_frame[3];
    let rect = [
        view[0] + ten.duration_frame[0],
        top,
        ten.duration_frame[2],
        ten.duration_frame[3],
    ];
    let ink = ink_bbox(&ten_image, rect, scale).expect("10 h duration ink");
    let expected = expected_text_px(&ten.duration, ten.font_size, scale);
    let width = (ink.2 - ink.0 + 1) as f32;
    assert!(
        width >= expected * 0.88,
        "10 h compact duration is clipped: ink {width} vs expected {expected}"
    );
    let elapsed_top = view[1] + view[3] - ten.elapsed_frame[1] - ten.elapsed_frame[3];
    let elapsed_rect = [
        view[0] + ten.elapsed_frame[0],
        elapsed_top,
        ten.elapsed_frame[2],
        ten.elapsed_frame[3],
    ];
    let elapsed_ink = ink_bbox(&ten_image, elapsed_rect, scale).expect("10 h elapsed ink");
    let elapsed_width = (elapsed_ink.2 - elapsed_ink.0 + 1) as f32;
    let elapsed_expected = expected_text_px("9:59:59", ten.font_size, scale);
    assert!(
        elapsed_width >= elapsed_expected * 0.88,
        "10 h compact elapsed is clipped: ink {elapsed_width} vs expected {elapsed_expected}"
    );
    assert!(elapsed_ink.2 < ink.0, "10 h compact labels overlap");
    hover_and_settle(&mut driver);
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);
    eprintln!("HOUR_MEDIA_PIXELS dir={}", dir.display());
}

// REG-024: see docs/regressions.md
#[test]
fn deep_park_then_hour_media_still_opens_on_hover() {
    if std::env::var("GLANCE_E2E_DRIVER").as_deref() != Ok("live") {
        eprintln!("hour_media_live: skipped (GLANCE_E2E_DRIVER != live)");
        return;
    }
    let mut driver = LiveAppDriver::with_edge_monitor();
    park_pointer_away(&mut driver);
    // A deliberate park fences hover until the next real re-arm. Starting hour media while
    // the monitor is already armed must clear that fence from the focus recheck.
    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(driver.phase(), NotchPhase::DeepDormant);
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        HOUR_TRACK_SECS,
        HOUR_POSITION_SECS,
    )));
    driver.advance(Duration::from_millis(350));
    assert_eq!(driver.phase(), NotchPhase::CompactPill);
    hover_and_settle(&mut driver);
    assert_eq!(
        driver.phase(),
        NotchPhase::ExpandedNotch,
        "a focus re-arm with hour media must not leave the dismissal fence stuck"
    );
}

#[test]
fn hour_boundary_and_unknown_position_keep_the_compact_clock_and_hover() {
    if std::env::var("GLANCE_E2E_DRIVER").as_deref() != Ok("live") {
        eprintln!("hour_media_live: skipped (GLANCE_E2E_DRIVER != live)");
        return;
    }
    let mut driver = LiveAppDriver::with_edge_monitor();
    park_pointer_away(&mut driver);
    // 59:59 is the last m:ss compact label; the next tick crosses into h:mm:ss and must not
    // break the native glyph path or the passive reveal.
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(5_316.0, 3_599.0)));
    driver.advance(Duration::from_millis(350));
    let before = driver.native_media_time().expect("59:59 compact frame");
    assert_eq!(before.elapsed, "59:59");
    std::thread::sleep(Duration::from_millis(1_600));
    driver.refresh_now();
    let after = driver.native_media_time().expect("1:00:00 compact frame");
    assert_eq!(after.elapsed, "1:00:00");
    assert!(after.compact_timer_armed);
    hover_and_settle(&mut driver);
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);

    // Unknown position still shows `–:––` beside the real duration and opens on hover.
    driver.dispatch(PlatformEvent::MediaPlaybackCleared);
    driver.advance(Duration::from_millis(120));
    let mut unknown = track(5_316.0, 0.0);
    unknown.position_known = false;
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(unknown));
    driver.advance(Duration::from_millis(350));
    let compact = driver.native_media_time().expect("unknown compact frame");
    assert_eq!(compact.elapsed, "–:––");
    assert_eq!(compact.duration, "1:28:36");
    hover_and_settle(&mut driver);
    assert_eq!(driver.phase(), NotchPhase::ExpandedNotch);
    let expanded = driver.native_media_time().expect("unknown expanded frame");
    assert_eq!(expanded.elapsed, "–:––");
    assert_eq!(expanded.duration, "1:28:36");
}
