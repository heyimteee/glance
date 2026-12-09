//! REG-011 / media coverage: real-world browser and app Now Playing payloads.
//!
//! Every case is built from a payload shape the MediaRemote adapter actually receives (empty
//! artist, missing duration, live streams, huge durations, emoji/CJK, no artwork) and is
//! asserted through the same parse → clock → label path the notch uses. The point is that no
//! real shape is silently dropped or rendered as a fabricated `0:00`.

use std::time::Instant;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::media::{
    MediaLabels, MediaProvider, MediaTrack, PlaybackClock, PlaybackContent, PlaybackObservation,
    PlaybackObservationAge, PlaybackState,
};
use glance_core::media_adapter::{AdapterEvent, parse_adapter_line_at, system_source_label};
use glance_core::media_time::{MediaTimeFrame, UNKNOWN_MEDIA_TIME_TEXT};
use glance_core::platform::{FakePlatform, PlatformEvent};
use serde_json::json;

/// Fixed adapter measurement instant used by every fixture.
const BASE_TS_MICROS: i64 = 1_796_286_689_549_975;

#[allow(clippy::too_many_arguments)]
fn payload(
    title: &str,
    artist: &str,
    album: &str,
    bundle: &str,
    playing: bool,
    rate: f64,
    elapsed_micros: Option<i64>,
    duration_micros: Option<i64>,
) -> String {
    let mut value = json!({
        "title": title,
        "artist": artist,
        "album": album,
        "bundleIdentifier": bundle,
        "playing": playing,
        "playbackRate": rate,
        "timestampEpochMicros": BASE_TS_MICROS,
    });
    if let Some(elapsed) = elapsed_micros {
        value["elapsedTimeMicros"] = json!(elapsed);
    }
    if let Some(duration) = duration_micros {
        value["durationMicros"] = json!(duration);
    }
    value.to_string()
}

fn parse(line: &str) -> MediaTrack {
    let AdapterEvent::Snapshot(snapshot) = parse_adapter_line_at(line, Instant::now()) else {
        panic!("expected a snapshot, got {line}");
    };
    snapshot.track
}

/// Applies one adapter snapshot at the receipt instant and returns the labels/frame the UI sees.
fn present(track: &MediaTrack, age_secs: f64, receipt_secs: f64) -> (MediaLabels, MediaTimeFrame) {
    let mut clock = PlaybackClock::new();
    clock.observe_captured(
        PlaybackObservation {
            content: PlaybackContent::from_track(track),
            position_secs: track.position_known.then_some(track.position_secs),
            duration_secs: track.duration_secs,
            playback_state: track.playback_state,
            rate: track.playback_rate,
            age: PlaybackObservationAge::Measured(age_secs),
        },
        0.01,
        receipt_secs,
    );
    (
        MediaLabels::from_track(track),
        MediaTimeFrame::at(track, &clock, receipt_secs),
    )
}

struct Case {
    name: &'static str,
    line: String,
    age_secs: f64,
    source: &'static str,
    title: &'static str,
    subtitle: &'static str,
    playing: bool,
    position_known: bool,
    duration_known: bool,
    elapsed: &'static str,
    duration: &'static str,
}

#[allow(clippy::too_many_arguments)]
fn case(
    name: &'static str,
    title: &'static str,
    artist: &'static str,
    album: &'static str,
    bundle: &'static str,
    playing: bool,
    rate: f64,
    elapsed_micros: Option<i64>,
    duration_micros: Option<i64>,
    age_secs: f64,
    source: &'static str,
    subtitle: &'static str,
    position_known: bool,
    duration_known: bool,
    elapsed: &'static str,
    duration: &'static str,
) -> Case {
    Case {
        name,
        line: payload(
            title,
            artist,
            album,
            bundle,
            playing,
            rate,
            elapsed_micros,
            duration_micros,
        ),
        age_secs,
        source,
        title,
        subtitle,
        playing,
        position_known,
        duration_known,
        elapsed,
        duration,
    }
}

fn media_coverage_cases() -> Vec<Case> {
    vec![
        // The exact #REG-011 payload: Chrome reports the site name as the title, no artist,
        // elapsed 0 measured ~24.5 minutes before receipt, and a 2:24:43 film.
        case(
            "netflix-chrome",
            "Netflix",
            "",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(0),
            Some(8_683_966_958),
            1_470.0,
            "Google Chrome",
            "Google Chrome",
            true,
            true,
            "24:30",
            "2:24:43",
        ),
        case(
            "youtube-chrome",
            "Lo-fi beats to relax/study to",
            "Chill Channel",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(95_500_000),
            Some(3_600_000_000),
            2.5,
            "Google Chrome",
            "Chill Channel",
            true,
            true,
            "1:38",
            "1:00:00",
        ),
        case(
            "youtube-music-chrome",
            "Midnight City",
            "M83",
            "Hurry Up, We're Dreaming",
            "com.google.Chrome",
            true,
            1.0,
            Some(45_200_000),
            Some(243_000_000),
            1.0,
            "Google Chrome",
            "M83",
            true,
            true,
            "0:46",
            "4:03",
        ),
        case(
            "disney-plus-chrome",
            "The Mandalorian",
            "",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(0),
            Some(2_280_000_000),
            60.0,
            "Google Chrome",
            "Google Chrome",
            true,
            true,
            "1:00",
            "38:00",
        ),
        case(
            "prime-video-safari",
            "The Boys",
            "",
            "",
            "com.apple.Safari",
            true,
            1.0,
            Some(0),
            Some(3_600_000_000),
            120.0,
            "Safari",
            "Safari",
            true,
            true,
            "2:00",
            "1:00:00",
        ),
        case(
            "twitch-live-chrome",
            "Ranked grind",
            "streamer",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(5_000_000_000),
            None,
            3.0,
            "Google Chrome",
            "streamer",
            true,
            false,
            "1:23:23",
            UNKNOWN_MEDIA_TIME_TEXT,
        ),
        case(
            "twitch-live-without-elapsed",
            "Ranked grind",
            "streamer",
            "",
            "com.google.Chrome",
            true,
            1.0,
            None,
            None,
            3.0,
            "Google Chrome",
            "streamer",
            false,
            false,
            UNKNOWN_MEDIA_TIME_TEXT,
            UNKNOWN_MEDIA_TIME_TEXT,
        ),
        case(
            "spotify-web-chrome",
            "Starboy",
            "The Weeknd",
            "Starboy",
            "com.google.Chrome",
            true,
            1.0,
            Some(12_500_000),
            Some(200_040_000),
            1.0,
            "Google Chrome",
            "The Weeknd",
            true,
            true,
            "0:13",
            "3:20",
        ),
        case(
            "spotify-app-paused",
            "Starboy",
            "The Weeknd",
            "Starboy",
            "com.spotify.client",
            false,
            0.0,
            Some(12_500_000),
            Some(200_040_000),
            99.0,
            "Spotify",
            "The Weeknd",
            true,
            true,
            "0:12",
            "3:20",
        ),
        case(
            "apple-music-app",
            "Starboy",
            "The Weeknd",
            "Starboy",
            "com.apple.Music",
            true,
            1.0,
            Some(30_000_000),
            Some(369_626_000),
            2.0,
            "Music",
            "The Weeknd",
            true,
            true,
            "0:32",
            "6:09",
        ),
        case(
            "soundcloud-chrome",
            "Dreams",
            "Fleetwood Mac",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(10_000_000),
            Some(180_000_000),
            1.0,
            "Google Chrome",
            "Fleetwood Mac",
            true,
            true,
            "0:11",
            "3:00",
        ),
        case(
            "podcasts-app",
            "Episode 42: The Long Road",
            "The Show",
            "",
            "com.apple.podcasts",
            true,
            1.0,
            Some(10_000_000),
            Some(2_700_000_000),
            5.0,
            "Podcasts",
            "The Show",
            true,
            true,
            "0:15",
            "45:00",
        ),
        case(
            "safari-video",
            "Keynote",
            "",
            "",
            "com.apple.Safari",
            true,
            1.0,
            Some(60_000_000),
            Some(600_000_000),
            1.0,
            "Safari",
            "Safari",
            true,
            true,
            "1:01",
            "10:00",
        ),
        case(
            "edge-browser",
            "Video",
            "",
            "",
            "com.microsoft.edgemac",
            true,
            1.0,
            Some(0),
            Some(600_000_000),
            2.0,
            "Microsoft Edge",
            "Microsoft Edge",
            true,
            true,
            "0:02",
            "10:00",
        ),
        case(
            "brave-browser",
            "Video",
            "",
            "",
            "com.brave.Browser",
            true,
            1.0,
            Some(0),
            Some(600_000_000),
            2.0,
            "Brave",
            "Brave",
            true,
            true,
            "0:02",
            "10:00",
        ),
        case(
            "arc-browser",
            "Video",
            "",
            "",
            "company.thebrowser.Browser",
            true,
            1.0,
            Some(0),
            Some(600_000_000),
            2.0,
            "Arc",
            "Arc",
            true,
            true,
            "0:02",
            "10:00",
        ),
        case(
            "firefox-browser",
            "Video",
            "",
            "",
            "org.mozilla.firefox",
            true,
            1.0,
            Some(0),
            Some(600_000_000),
            2.0,
            "Firefox",
            "Firefox",
            true,
            true,
            "0:02",
            "10:00",
        ),
        case(
            "helium-browser",
            "Video",
            "",
            "",
            "net.imput.helium",
            true,
            1.0,
            Some(0),
            Some(600_000_000),
            2.0,
            "Helium",
            "Helium",
            true,
            true,
            "0:02",
            "10:00",
        ),
        case(
            "vivaldi-opera-zen",
            "Video",
            "",
            "",
            "com.vivaldi.Vivaldi",
            true,
            1.0,
            Some(0),
            Some(600_000_000),
            2.0,
            "Vivaldi",
            "Vivaldi",
            true,
            true,
            "0:02",
            "10:00",
        ),
        case(
            "missing-duration",
            "Live radio",
            "Station",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(30_000_000),
            None,
            1.0,
            "Google Chrome",
            "Station",
            true,
            false,
            "0:31",
            UNKNOWN_MEDIA_TIME_TEXT,
        ),
        case(
            "zero-duration",
            "Live radio",
            "Station",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(30_000_000),
            Some(0),
            1.0,
            "Google Chrome",
            "Station",
            true,
            false,
            "0:31",
            UNKNOWN_MEDIA_TIME_TEXT,
        ),
        case(
            "negative-duration",
            "Live radio",
            "Station",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(30_000_000),
            Some(-5_000_000),
            1.0,
            "Google Chrome",
            "Station",
            true,
            false,
            "0:31",
            UNKNOWN_MEDIA_TIME_TEXT,
        ),
        case(
            "rate-zero-while-playing",
            "Odd stream",
            "Station",
            "",
            "com.google.Chrome",
            true,
            0.0,
            Some(30_000_000),
            None,
            2.0,
            "Google Chrome",
            "Station",
            true,
            false,
            "0:32",
            UNKNOWN_MEDIA_TIME_TEXT,
        ),
        case(
            "huge-duration-clamped",
            "Long film",
            "",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(3_600_000_000),
            Some(90_000_000_000),
            0.0,
            "Google Chrome",
            "Google Chrome",
            true,
            true,
            "1:00:00",
            "24:00:00",
        ),
        case(
            "emoji-cjk-title",
            "東京物語 🎬",
            "是枝裕和",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(60_000_000),
            Some(7_380_000_000),
            1.0,
            "Google Chrome",
            "是枝裕和",
            true,
            true,
            "1:01",
            "2:03:00",
        ),
        case(
            "no-artist-no-album",
            "A film",
            "",
            "",
            "com.google.Chrome",
            true,
            1.0,
            Some(0),
            Some(5_400_000_000),
            90.0,
            "Google Chrome",
            "Google Chrome",
            true,
            true,
            "1:30",
            "1:30:00",
        ),
    ]
}

// REG-011: every real-world payload shape (incl. the exact Netflix/Chrome one) is shown.
#[test]
fn every_real_world_payload_is_shown_with_a_truthful_clock() {
    for case in media_coverage_cases() {
        let track = parse(&case.line);
        let receipt = BASE_TS_MICROS as f64 / 1_000_000.0 + 10.0;
        let (labels, frame) = present(&track, case.age_secs, receipt);

        assert_eq!(track.title, case.title, "{}: title", case.name);
        assert_eq!(labels.source_label, case.source, "{}: source", case.name);
        assert_eq!(labels.subtitle, case.subtitle, "{}: subtitle", case.name);
        assert_eq!(
            track.playback_state == PlaybackState::Playing,
            case.playing,
            "{}: playback state",
            case.name
        );
        assert_eq!(
            track.position_known, case.position_known,
            "{}: position_known",
            case.name
        );
        assert_eq!(
            frame.duration_known, case.duration_known,
            "{}: duration_known",
            case.name
        );
        assert_eq!(frame.elapsed_text, case.elapsed, "{}: elapsed", case.name);
        assert_eq!(
            frame.duration_text, case.duration,
            "{}: duration",
            case.name
        );
    }
}

fn display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

// REG-011: the exact captured payload reaches CompactPill with a live clock.
#[test]
fn the_exact_netflix_payload_reaches_the_notch_and_starts_the_media_clock() {
    let case = media_coverage_cases()
        .into_iter()
        .find(|case| case.name == "netflix-chrome")
        .expect("netflix fixture");
    let mut track = parse(&case.line);
    let now = 1_000.0;
    track.position_timestamp_secs = now;

    let mut session =
        NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display()]));
    session.dispatch(PlatformEvent::MediaPlaybackObserved {
        track,
        measured_age_secs: case.age_secs,
        receipt_latency_secs: 0.01,
    });

    let media = session.machine().media();
    assert!(session.machine().is_media_active());
    assert_eq!(
        session.machine().phase(),
        glance_core::machine::NotchPhase::CompactPill
    );
    assert!(session.machine().should_show_compact_pill());
    let track = media
        .track()
        .expect("the Netflix item is the selected track");
    assert_eq!(track.title, "Netflix");
    assert_eq!(track.resolved_source_label(), "Google Chrome");
    assert_eq!(track.provider, MediaProvider::MediaRemote);
    assert!((media.playback_position_at(now) - case.age_secs).abs() < 1e-6);
    let labels = MediaLabels::from_track(track);
    assert_eq!(labels.subtitle, "Google Chrome");
    let frame = MediaTimeFrame::at(track, media.clock(), now);
    assert_eq!(frame.elapsed_text, "24:30");
    assert_eq!(frame.duration_text, "2:24:43");
}

#[test]
fn an_artwork_less_browser_video_still_gets_a_generated_cover_initial() {
    let case = media_coverage_cases()
        .into_iter()
        .find(|case| case.name == "netflix-chrome")
        .expect("netflix fixture");
    let track = parse(&case.line);
    assert!(track.artwork_key.is_none());
    let fallback = glance_core::media::generated_fallback_cover(&track);
    assert_eq!(fallback.initial, "N");
}

#[test]
fn every_real_browser_and_app_bundle_has_a_readable_source_label() {
    for (bundle, label) in [
        ("com.google.Chrome", "Google Chrome"),
        ("com.google.Chrome.canary", "Google Chrome Canary"),
        ("com.google.Chrome.beta", "Google Chrome Beta"),
        ("com.apple.Safari", "Safari"),
        (
            "com.apple.SafariTechnologyPreview",
            "Safari Technology Preview",
        ),
        ("company.thebrowser.Browser", "Arc"),
        ("com.brave.Browser", "Brave"),
        ("com.microsoft.edgemac", "Microsoft Edge"),
        ("org.mozilla.firefox", "Firefox"),
        ("com.vivaldi.Vivaldi", "Vivaldi"),
        ("com.operasoftware.Opera", "Opera"),
        ("app.zen-browser.zen", "Zen"),
        ("net.imput.helium", "Helium"),
        ("com.apple.Music", "Music"),
        ("com.spotify.client", "Spotify"),
        ("com.apple.podcasts", "Podcasts"),
        ("com.apple.QuickTimePlayerX", "QuickTime Player"),
        ("com.apple.TV", "Apple TV"),
        ("com.apple.iTunes", "iTunes"),
    ] {
        assert_eq!(system_source_label(Some(bundle)), label, "{bundle}");
    }
}

#[test]
fn metadata_free_titles_fall_back_to_stable_placeholder_labels() {
    let empty = MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: Some("com.google.Chrome".into()),
        source_label: "Google Chrome".into(),
        track_id: "sys:com.google.Chrome:|".into(),
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        duration_secs: 0.0,
        position_secs: 0.0,
        position_timestamp_secs: 0.0,
        position_known: false,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(glance_core::media::RepeatMode::Off),
        artwork_key: None,
    };
    let labels = MediaLabels::from_track(&empty);
    assert_eq!(labels.compact_title, "Now Playing");
    assert_eq!(labels.expanded_title, "Unknown Track");
    assert_eq!(labels.subtitle, "Google Chrome");
}

#[test]
fn a_site_name_title_is_never_treated_as_a_placeholder() {
    // Chrome's Netflix integration publishes the site name, not the film title. It is still
    // real user-visible metadata and must not be replaced or hidden.
    let track = parse(&payload(
        "Netflix",
        "",
        "",
        "com.google.Chrome",
        true,
        1.0,
        Some(0),
        Some(8_683_966_958),
    ));
    assert_eq!(track.title, "Netflix");
    assert_eq!(MediaLabels::from_track(&track).title, "Netflix");
}
