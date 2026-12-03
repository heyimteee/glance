use std::time::{Duration, Instant};

use glance_core::config::AppConfig;
use glance_core::media::{ArtworkKey, MediaIdentity, PlaybackState};
use glance_core::media_adapter::{
    ADAPTER_MAX_ARTWORK_BYTES, ADAPTER_MAX_LINE_BYTES, AdapterEvent, MediaHelperInfo,
    MediaHelperStatus, artwork_url_is_fetchable, parse_adapter_line, parse_adapter_line_at,
    system_source_label,
};

const HELIUM_BUNDLE: &str = "net.imput.helium";
/// Valid 1×1 transparent PNG used only to prove bounded artwork decode.
const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn payload(title: &str, artist: &str, playing: bool) -> String {
    format!(
        r#"{{"playbackRate":{},"album":"","elapsedTime":21.046602,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"{HELIUM_BUNDLE}","processIdentifier":1603,"title":"{title}","duration":1420.04,"artist":"{artist}","contentItemIdentifier":"5A0F9E90-4AAB-45BF-A35D-FD9B7B036BD6","playing":{playing}}}"#,
        if playing { 1 } else { 0 }
    )
}

fn parse_track(line: &str) -> AdapterEvent {
    parse_adapter_line(line)
}

fn parse_snapshot(line: &str) -> glance_core::media_adapter::AdapterNowPlaying {
    let AdapterEvent::Snapshot(snapshot) = parse_track(line) else {
        panic!("expected parsed snapshot");
    };
    *snapshot
}

#[test]
fn parses_browser_now_playing_payload_with_source_identity() {
    let line = payload("Imagination and Counters", "Chill Channel", true);
    let snapshot = parse_snapshot(&line);
    let track = snapshot.track;
    assert_eq!(track.title, "Imagination and Counters");
    assert_eq!(track.artist, "Chill Channel");
    assert_eq!(track.playback_state, PlaybackState::Playing);
    assert_eq!(track.source_bundle_id.as_deref(), Some(HELIUM_BUNDLE));
    assert_eq!(track.source_label, "Helium");
    assert_eq!(track.track_id, "5A0F9E90-4AAB-45BF-A35D-FD9B7B036BD6");
    assert!((track.duration_secs - 1420.04).abs() < 1e-3);
    assert!((track.position_secs - 21.046602).abs() < 1e-3);
    assert_eq!(track.playback_rate, 1.0);
    assert!(snapshot.position_known);
    assert_eq!(track.resolved_bundle_id(), Some(HELIUM_BUNDLE));
    assert_eq!(track.resolved_source_label(), "Helium");
    assert_eq!(
        track.provider,
        glance_core::media::MediaProvider::MediaRemote
    );
    assert!(snapshot.captured_at <= Instant::now());
}

#[test]
fn elapsed_rate_and_state_are_preserved_independently() {
    let line = format!(
        r#"{{"playbackRate":1.25,"album":"","elapsedTime":95.5,"bundleIdentifier":"{HELIUM_BUNDLE}","title":"Speed","duration":600,"artist":"","contentItemIdentifier":"rate-1","playing":true}}"#
    );
    let parsed = parse_snapshot(&line);
    assert_eq!(parsed.track.playback_state, PlaybackState::Playing);
    assert!((parsed.track.playback_rate - 1.25).abs() < 1e-9);
    assert!((parsed.track.position_secs - 95.5).abs() < 1e-9);

    let paused = format!(
        r#"{{"playbackRate":0,"album":"","elapsedTime":95.5,"bundleIdentifier":"{HELIUM_BUNDLE}","title":"Speed","duration":600,"artist":"","contentItemIdentifier":"rate-1","playing":false}}"#
    );
    let parsed = parse_snapshot(&paused);
    assert_eq!(parsed.track.playback_state, PlaybackState::Paused);
    assert_eq!(parsed.track.playback_rate, 0.0);
    assert!((parsed.track.position_secs - 95.5).abs() < 1e-9);

    // A metadata event without elapsed time must not claim a position of zero.
    let metadata_only = format!(
        r#"{{"album":"","bundleIdentifier":"{HELIUM_BUNDLE}","title":"Speed","duration":600,"artist":"","contentItemIdentifier":"rate-1"}}"#
    );
    let parsed = parse_snapshot(&metadata_only);
    assert!(!parsed.position_known);
    assert_eq!(parsed.track.position_secs, 0.0);
}

#[test]
fn the_adapter_measurement_timestamp_offsets_elapsed_to_the_receipt_instant() {
    let measured_epoch_secs = 1_795_596_824.25_f64;
    let receipt_epoch_secs = measured_epoch_secs + 0.75;
    let line = format!(
        r#"{{"title":"Timestamped","artist":"M83","durationMicros":180000000,"elapsedTimeMicros":30000000,"timestampEpochMicros":{},"bundleIdentifier":"{HELIUM_BUNDLE}","playing":true,"playbackRate":1}}"#,
        (measured_epoch_secs * 1_000_000.0).round() as i64
    );
    let snapshot = parse_snapshot(&line);

    assert!((snapshot.track.position_secs - 30.0).abs() < 1e-9);
    assert!((snapshot.track.duration_secs - 180.0).abs() < 1e-9);
    assert_eq!(snapshot.measured_at_epoch_secs, Some(measured_epoch_secs));
    let age = snapshot
        .measured_age_secs(receipt_epoch_secs)
        .expect("a valid adapter timestamp has a measurable age");
    assert!(
        (age - 0.75).abs() < 1e-6,
        "elapsed must be advanced from the adapter's measurement to receipt, got {age}"
    );
}

#[test]
fn the_adapter_iso_timestamp_is_read_as_the_measurement_instant() {
    // The vendored adapter prints `timestamp` without fractional seconds unless `--micros`
    // is used. It is still a real measurement instant, not a metadata-change time.
    let snapshot = parse_snapshot(&payload("Receipt Truth", "", true));
    assert_eq!(
        snapshot.measured_at_epoch_secs,
        Some(1_795_596_824.0),
        "2026-11-25T08:53:44Z is epoch 1795596824"
    );
    let age = snapshot
        .measured_age_secs(1_795_596_824.5)
        .expect("valid ISO timestamp");
    assert!((age - 0.5).abs() < 1e-9);
}

#[test]
fn an_absent_or_invalid_adapter_timestamp_has_no_measurement_age() {
    for line in [
        r#"{"title":"No Time","artist":"","elapsedTime":10,"duration":100,"bundleIdentifier":"test.browser","playing":true}"#,
        r#"{"title":"Bad Time","artist":"","elapsedTime":10,"duration":100,"timestamp":"not a date","bundleIdentifier":"test.browser","playing":true}"#,
    ] {
        let snapshot = parse_snapshot(line);
        assert!(snapshot.measured_at_epoch_secs.is_none());
        assert!(snapshot.measured_age_secs(1_795_596_824.5).is_none());
    }
}

#[test]
fn a_future_adapter_timestamp_is_ignored_instead_of_advancing_playback() {
    // The adapter's wall clock must never anchor ahead of the app: a timestamp in the future
    // (clock skew, a step while the helper ran) cannot be a measured age, and the payload is
    // accepted with age 0 rather than dropped or displayed as negative progress.
    let measured_epoch_secs = 1_795_596_900.0_f64;
    let receipt_epoch_secs = 1_795_596_824.5;
    let line = format!(
        r#"{{"title":"Future","artist":"","durationMicros":180000000,"elapsedTimeMicros":30000000,"timestampEpochMicros":{},"bundleIdentifier":"{HELIUM_BUNDLE}","playing":true,"playbackRate":1}}"#,
        (measured_epoch_secs * 1_000_000.0).round() as i64
    );
    let snapshot = parse_snapshot(&line);
    assert_eq!(
        snapshot.measured_age_secs(receipt_epoch_secs),
        Some(0.0),
        "a future measurement instant must not advance the position"
    );
}

// REG-003: see docs/regressions.md
#[test]
fn a_minutes_old_adapter_timestamp_is_a_usable_measurement_age() {
    // Helium/Chromium publishes elapsedTime only on play/seek/pause, stamped with that
    // instant. During normal playback the stamp is minutes old; it is still the measurement
    // instant and must advance the position by its full age.
    let measured_epoch_secs = 1_795_596_397.13_f64;
    let receipt_epoch_secs = measured_epoch_secs + 427.37;
    let line = format!(
        r#"{{"title":"Helium","artist":"","durationMicros":1420000000,"elapsedTimeMicros":503490000,"timestampEpochMicros":{},"bundleIdentifier":"{HELIUM_BUNDLE}","playing":true,"playbackRate":1}}"#,
        (measured_epoch_secs * 1_000_000.0).round() as i64
    );
    let snapshot = parse_snapshot(&line);
    let age = snapshot
        .measured_age_secs(receipt_epoch_secs)
        .expect("a minutes-old measurement is still usable");
    assert!((age - 427.37).abs() < 1e-6, "expected 427.37 s, got {age}");
    assert!((snapshot.track.position_secs + age - 930.86).abs() < 1e-6);
}

#[test]
fn a_normal_adapter_measurement_age_is_used_exactly() {
    // 1.5 s is inside the accepted window: the position advances by the real measured age.
    let measured_epoch_secs = 1_795_596_823.0_f64;
    let receipt_epoch_secs = measured_epoch_secs + 1.5;
    let line = format!(
        r#"{{"title":"Normal","artist":"","durationMicros":180000000,"elapsedTimeMicros":30000000,"timestampEpochMicros":{},"bundleIdentifier":"{HELIUM_BUNDLE}","playing":true,"playbackRate":1}}"#,
        (measured_epoch_secs * 1_000_000.0).round() as i64
    );
    let snapshot = parse_snapshot(&line);
    let age = snapshot
        .measured_age_secs(receipt_epoch_secs)
        .expect("a normal measurement age is usable");
    assert!((age - 1.5).abs() < 1e-9, "expected 1.5 s, got {age}");
}

#[test]
fn captured_at_is_stamped_at_local_receipt_not_from_the_adapter_timestamp() {
    let line = payload("Receipt Truth", "", true);
    let captured = Instant::now() - Duration::from_millis(250);
    let AdapterEvent::Snapshot(snapshot) = parse_adapter_line_at(&line, captured) else {
        panic!("expected parsed snapshot");
    };
    assert_eq!(snapshot.captured_at, captured);
    let age = snapshot.captured_at.elapsed();
    assert!(age >= Duration::from_millis(200));
}

#[test]
fn parses_stream_wrapper_and_decodes_bounded_artwork() {
    let line = format!(
        r#"{{"type":"data","diff":false,"payload":{{"playbackRate":1,"album":"","elapsedTime":5.0,"timestamp":"2026-11-25T08:53:44Z","bundleIdentifier":"{HELIUM_BUNDLE}","processIdentifier":1603,"title":"Streamed","duration":120.0,"artist":"","contentItemIdentifier":"item-1","playing":true,"artworkData":"{ONE_PIXEL_PNG_B64}","artworkMimeType":"image/png"}}}}"#
    );
    let snapshot = parse_snapshot(&line);
    assert_eq!(snapshot.track.title, "Streamed");
    let artwork = snapshot.artwork.expect("valid 1px PNG must decode");
    assert_eq!(artwork.width, 1);
    assert_eq!(artwork.height, 1);
    assert!(artwork.rgba.len() <= glance_core::media::ARTWORK_MAX_BYTES);
    assert_eq!(
        snapshot.track.artwork_key.as_deref(),
        Some(ArtworkKey::from_fingerprint(artwork.fingerprint).as_str())
    );
    assert!(snapshot.artwork_url.is_none());
}

#[test]
fn metadata_only_snapshot_has_no_artwork_key_but_the_same_stable_identity() {
    let with_art = format!(
        r#"{{"playbackRate":1,"album":"Album","elapsedTime":12.0,"bundleIdentifier":"{HELIUM_BUNDLE}","title":"Same Track","duration":180,"artist":"Artist","contentItemIdentifier":"same-1","playing":true,"artworkData":"{ONE_PIXEL_PNG_B64}","artworkMimeType":"image/png"}}"#
    );
    let without_art = format!(
        r#"{{"playbackRate":1,"album":"","elapsedTime":12.4,"bundleIdentifier":"{HELIUM_BUNDLE}","title":"Same Track","duration":180,"artist":"Artist","contentItemIdentifier":"same-1","playing":true}}"#
    );
    let first = parse_snapshot(&with_art);
    let second = parse_snapshot(&without_art);
    assert!(first.track.artwork_key.is_some());
    assert!(second.track.artwork_key.is_none());
    assert_eq!(
        MediaIdentity::from_track(&first.track),
        MediaIdentity::from_track(&second.track),
        "a metadata-only snapshot is the same track, not a track change"
    );
}

#[test]
fn artwork_url_and_mime_are_bounded_and_http_only() {
    let line = format!(
        r#"{{"playbackRate":1,"album":"","elapsedTime":2.0,"bundleIdentifier":"{HELIUM_BUNDLE}","title":"URL Art","duration":180,"artist":"","contentItemIdentifier":"url-1","playing":true,"artworkUrl":"https://example.com/cover.png","artworkMimeType":"image/png"}}"#
    );
    let snapshot = parse_snapshot(&line);
    assert_eq!(
        snapshot.artwork_url.as_deref(),
        Some("https://example.com/cover.png")
    );
    assert_eq!(snapshot.artwork_mime_type.as_deref(), Some("image/png"));
    assert_eq!(
        snapshot.track.artwork_key.as_deref(),
        Some("url:https://example.com/cover.png")
    );

    let unsafe_line = format!(
        r#"{{"title":"Bad URL","artist":"","playing":true,"bundleIdentifier":"{HELIUM_BUNDLE}","artworkUrl":"file:///etc/passwd","artworkMimeType":"image/png"}}"#
    );
    let snapshot = parse_snapshot(&unsafe_line);
    assert!(snapshot.artwork_url.is_none());
    assert!(snapshot.track.artwork_key.is_none());

    let non_image_mime = format!(
        r#"{{"title":"Bad Mime","artist":"","playing":true,"bundleIdentifier":"{HELIUM_BUNDLE}","artworkUrl":"https://example.com/cover.png","artworkMimeType":"text/html"}}"#
    );
    let snapshot = parse_snapshot(&non_image_mime);
    assert!(snapshot.artwork_url.is_none());
}

#[test]
fn artwork_urls_require_public_https_hosts() {
    assert!(artwork_url_is_fetchable("https://example.com/cover.png"));
    assert!(artwork_url_is_fetchable(
        "https://cdn.example.co.uk:8443/cover.jpg?size=600"
    ));
    for blocked in [
        "http://example.com/cover.png",
        "file:///etc/passwd",
        "https://localhost/cover.png",
        "https://media.local/cover.png",
        "https://127.0.0.1/cover.png",
        "https://10.0.0.7/cover.png",
        "https://172.16.0.3/cover.png",
        "https://192.168.1.4/cover.png",
        "https://169.254.20.1/cover.png",
        "https://[::1]/cover.png",
        "https://[fd00::1]/cover.png",
        "https://user:pass@example.com/cover.png",
        "https://example.com\\@127.0.0.1/cover.png",
        "https:///cover.png",
        "https://intranet/cover.png",
    ] {
        assert!(
            !artwork_url_is_fetchable(blocked),
            "unsafe artwork URL must be rejected: {blocked}"
        );
    }
}

#[test]
fn paused_browser_payload_stays_paused_with_elapsed_position() {
    let line = payload("Paused Track", "", false);
    let snapshot = parse_snapshot(&line);
    assert_eq!(snapshot.track.playback_state, PlaybackState::Paused);
    assert!((snapshot.track.position_secs - 21.046602).abs() < 1e-3);
    assert!(snapshot.artwork.is_none());
}

#[test]
fn empty_or_metadata_free_payload_clears_the_system_source() {
    for line in [
        r#"{"type":"data","diff":false,"payload":{}}"#,
        r#"{"playbackRate":0,"playing":false,"title":"","artist":"","bundleIdentifier":""}"#,
        "null",
        r#"{"type":"data","diff":false,"payload":null}"#,
    ] {
        assert!(
            matches!(parse_adapter_line(line), AdapterEvent::Cleared),
            "payload without metadata must clear the system source: {line}"
        );
    }
}

#[test]
fn malformed_and_oversized_lines_are_rejected_without_allocation() {
    assert!(matches!(
        parse_adapter_line("not-json"),
        AdapterEvent::Ignored
    ));
    assert!(matches!(
        parse_adapter_line(r#"{"type":"data","diff":false,"payload":"wrong"}"#),
        AdapterEvent::Ignored
    ));
    assert!(matches!(
        parse_adapter_line(r#"{"type":"log","payload":{"title":"not a track"}}"#),
        AdapterEvent::Ignored
    ));
    let oversized = format!(
        r#"{{"title":"{}"}}"#,
        "x".repeat(ADAPTER_MAX_LINE_BYTES + 1)
    );
    assert!(matches!(
        parse_adapter_line(&oversized),
        AdapterEvent::Ignored
    ));
}

#[test]
fn oversized_and_malformed_artwork_is_dropped_but_track_survives() {
    let huge = "A".repeat(ADAPTER_MAX_ARTWORK_BYTES + 16);
    let oversized = format!(
        r#"{{"title":"Huge Art","artist":"","playing":true,"bundleIdentifier":"{HELIUM_BUNDLE}","artworkData":"{huge}","artworkMimeType":"image/jpeg"}}"#
    );
    let AdapterEvent::Snapshot(snapshot) = parse_track(&oversized) else {
        panic!("oversized artwork must not drop the track");
    };
    let snapshot = *snapshot;
    assert_eq!(snapshot.track.title, "Huge Art");
    assert!(snapshot.artwork.is_none());

    let malformed = format!(
        r#"{{"title":"Bad Art","artist":"","playing":true,"bundleIdentifier":"{HELIUM_BUNDLE}","artworkData":"%%%%not-base64%%%%","artworkMimeType":"image/png"}}"#
    );
    let AdapterEvent::Snapshot(snapshot) = parse_track(&malformed) else {
        panic!("malformed artwork must not drop the track");
    };
    let snapshot = *snapshot;
    assert_eq!(snapshot.track.title, "Bad Art");
    assert!(snapshot.artwork.is_none());
    assert!(snapshot.track.artwork_key.is_none());
}

#[test]
fn unknown_system_sources_get_readable_labels_and_never_generic_now_playing_when_bundle_is_known() {
    assert_eq!(system_source_label(Some("net.imput.helium")), "Helium");
    assert_eq!(
        system_source_label(Some("com.google.Chrome")),
        "Google Chrome"
    );
    assert_eq!(system_source_label(Some("com.apple.Safari")), "Safari");
    assert_eq!(
        system_source_label(Some("com.example.SomePlayer")),
        "SomePlayer"
    );
    assert_eq!(system_source_label(None), "Now Playing");
    assert_eq!(system_source_label(Some("")), "Now Playing");
}

#[test]
fn helper_status_is_disabled_by_default_and_reports_measured_memory() {
    let default = MediaHelperInfo::default();
    assert_eq!(default.status, MediaHelperStatus::Disabled);
    assert_eq!(default.status_label(), "Disabled");
    assert_eq!(default.memory_bytes, None);

    let active = MediaHelperInfo::active(24 * 1024 * 1024);
    assert_eq!(active.status, MediaHelperStatus::Active);
    assert_eq!(active.status_label(), "Active");
    assert!((active.memory_mb().expect("measured helper memory") - 24.0).abs() < 1e-6);

    let unavailable = MediaHelperInfo::unavailable("adapter health check failed", None);
    assert_eq!(unavailable.status, MediaHelperStatus::Unavailable);
    assert_eq!(unavailable.status_label(), "Unavailable");
    assert_eq!(
        unavailable.detail.as_deref(),
        Some("adapter health check failed")
    );
}

#[test]
fn browser_system_media_is_enabled_by_default_for_fresh_installs() {
    assert!(
        AppConfig::default().universal_media_remote,
        "fresh installs must enable Browser & System Media by default"
    );
}
