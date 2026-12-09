//! Real-pixel contrast on the LIVE overlay window (not a headless scene).
//!
//! The live driver brings our own app window to each interactive state; `screencapture -l`
//! captures only that window. We then verify the rendered pixels contain a near-black surface
//! and text ink at AA contrast, for compact, expanded music, Shelf and Calendar states.

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use glance_core::contrast::{Srgba, contrast_ratio};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::shelf::ShelfEntry;
use glance_e2e::live::LiveAppDriver;
use glance_e2e::{NotchDriver, PlatformEvent};

fn capture(driver: &LiveAppDriver, path: &Path) -> image::RgbaImage {
    let _ = driver.window_number().expect("live overlay window number");
    let frame = driver.window_frame().expect("live overlay frame");
    // The overlay is flush with the top edge, so its AppKit frame top is the screen top.
    let x = frame.0.round() as i64;
    let region = format!(
        "{x},0,{},{}",
        frame.2.round() as i64,
        frame.3.round() as i64
    );
    let output = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-R", &region, path.to_str().expect("utf8")])
        .output()
        .expect("screencapture");
    assert!(
        output.status.success(),
        "screencapture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    image::open(path).expect("open live capture").to_rgba8()
}

fn assert_readable_pixels(image: &image::RgbaImage, state: &str) {
    let mut histogram: HashMap<[u8; 3], usize> = HashMap::new();
    for pixel in image.pixels() {
        if pixel.0[3] > 200 {
            *histogram
                .entry([pixel.0[0], pixel.0[1], pixel.0[2]])
                .or_default() += 1;
        }
    }
    let (background, count) = histogram
        .iter()
        .max_by_key(|(_, count)| *count)
        .expect("opaque pixels in live window");
    assert!(
        count > &(image.width() as usize * 20),
        "{state}: no dominant surface"
    );
    let bg = Srgba::new(
        f32::from(background[0]) / 255.0,
        f32::from(background[1]) / 255.0,
        f32::from(background[2]) / 255.0,
        1.0,
    );
    assert!(
        bg.relative_luminance() < 0.08,
        "{state}: notch surface is not near-black"
    );
    let best = histogram
        .keys()
        .map(|color| {
            contrast_ratio(
                Srgba::new(
                    f32::from(color[0]) / 255.0,
                    f32::from(color[1]) / 255.0,
                    f32::from(color[2]) / 255.0,
                    1.0,
                ),
                bg,
            )
        })
        .fold(1.0_f32, f32::max);
    assert!(best >= 4.5, "{state}: best live ink is {best:.2}:1");
    println!(
        "LIVE_PIXEL state={state} bg=#{:02X}{:02X}{:02X} best={best:.2}",
        background[0], background[1], background[2]
    );
}

#[test]
#[ignore = "requires Screen Recording TCC for this terminal; run from a GUI-permitted session"]
fn live_overlay_states_render_readable_text_on_black() {
    if std::env::var("GLANCE_E2E_DRIVER").as_deref() != Ok("live") {
        eprintln!("live_window_contrast: skipped (GLANCE_E2E_DRIVER != live)");
        return;
    }
    let temp = std::env::temp_dir().join(format!("glance-live-pixels-{}", std::process::id()));
    std::fs::create_dir_all(&temp).expect("temp pixels");
    let mut driver = LiveAppDriver::new();

    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: MediaProvider::AppleMusic.bundle_id().map(str::to_string),
        source_label: String::new(),
        track_id: "contrast".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: String::new(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }));
    driver.advance(Duration::from_millis(200));
    assert_readable_pixels(
        &capture(&driver, &temp.join("compact.png")),
        "compact-music",
    );

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    driver.advance(Duration::from_millis(160));
    assert_readable_pixels(
        &capture(&driver, &temp.join("expanded.png")),
        "expanded-music",
    );

    driver.dispatch(PlatformEvent::ShelfItemsLoaded(vec![
        ShelfEntry::text("hello shelf").expect("text"),
    ]));
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));
    driver.advance(Duration::from_millis(120));
    assert_readable_pixels(&capture(&driver, &temp.join("shelf.png")), "expanded-shelf");

    driver.dispatch(PlatformEvent::SetCalendarEnabled(true));
    driver.dispatch(PlatformEvent::CalendarAuthChanged(
        glance_core::calendar::CalendarAuthStatus::Authorized,
    ));
    driver.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: glance_core::calendar::CalendarWeekSnapshot::default(),
        now_epoch_secs: 0,
    });
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Home));
    driver.advance(Duration::from_millis(120));
    assert_readable_pixels(
        &capture(&driver, &temp.join("calendar.png")),
        "expanded-calendar",
    );

    if let Err(err) = std::fs::remove_dir_all(&temp) {
        eprintln!("temp pixels cleanup: {err}");
    }
}
