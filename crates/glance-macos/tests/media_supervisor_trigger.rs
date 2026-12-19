//! Deterministic supervisor lifecycle coverage without CoreAudio.
//!
//! The live adapter harness is the only place that exercises the real CoreAudio
//! process-output listener. SSH sessions have no audio session, so that one step is
//! skipped there. These tests inject the trigger directly into a supervisor backed by
//! a stub adapter, so helper start, first-snapshot memory sampling, periodic memory
//! refresh, status delivery, and idle stop stay covered in every environment.

#![cfg(target_os = "macos")]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glance_core::media_adapter::MediaHelperStatus;
use glance_macos::media::MediaUpdate;
use glance_macos::media_adapter::{
    AdapterPaths, HelperTimings, SystemMediaSupervisor, probe_now_playing_with_timeout,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct StubAdapter {
    dir: PathBuf,
}

impl StubAdapter {
    fn new(tag: &str) -> Self {
        Self::new_with_script(tag, &stub_script(None, 0))
    }

    fn new_with_script(tag: &str, script: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-media-supervisor-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join("MediaRemoteAdapter.framework"))
            .expect("create stub adapter framework dir");
        fs::write(
            dir.join("MediaRemoteAdapter.framework")
                .join("MediaRemoteAdapter"),
            b"stub",
        )
        .expect("write stub framework marker");
        fs::write(dir.join("mediaremote-adapter.pl"), script).expect("write stub adapter");
        fs::write(dir.join("MediaRemoteAdapterTestClient"), b"stub")
            .expect("write stub test client");
        Self { dir }
    }

    fn paths(&self) -> AdapterPaths {
        AdapterPaths::new(&self.dir)
    }
}

impl Drop for StubAdapter {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.dir) {
            eprintln!("stub adapter cleanup {}: {err}", self.dir.display());
        }
    }
}

/// Minimal adapter stand-in: `test`, `get`, and a `stream` that emits a snapshot after
/// 300 ms, grows its resident set 900 ms later, then streams until terminated.
const STUB_SCRIPT: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
my $track = '{"bundleIdentifier":"test.browser","title":"Stub Browser Track","artist":"Deterministic Channel","duration":120,"elapsedTime":3,"playbackRate":1}';
my $paused_track = '{"bundleIdentifier":"test.browser","title":"Stub Browser Track","artist":"Deterministic Channel","duration":120,"elapsedTime":3,"playbackRate":0,"playing":false}';
if ($command =~ /TestClient/ || $command eq 'test') {
    my $file = '__HEALTH_FILE__';
    my $fails = __HEALTH_FAILS__;
    if ($file ne '') {
        open my $append, '>>', $file or exit 3;
        print $append "x\n";
        close $append;
        open my $read, '<', $file or exit 3;
        my $count = 0;
        $count++ while <$read>;
        close $read;
        exit 3 if $count <= $fails;
    }
    exit 0;
}
if ($command eq 'get') { print $paused_track, "\n"; exit 0; }
if ($command eq 'stream') {
    select undef, undef, undef, 0.3;
    print '{"type":"data","diff":false,"payload":', $track, '}', "\n";
    select undef, undef, undef, 0.9;
    my $grow = 'x' x 8_000_000;
    while (1) {
        select undef, undef, undef, 0.2;
        print '{"type":"data","diff":false,"payload":', $track, '}', "\n";
    }
}
exit 0;
"#;

fn stub_script(health_file: Option<&PathBuf>, health_fails: u32) -> String {
    let file = health_file
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    STUB_SCRIPT
        .replace("__HEALTH_FILE__", &file)
        .replace("__HEALTH_FAILS__", &health_fails.to_string())
}

fn helper_process_count(adapter: &StubAdapter) -> usize {
    let pattern = format!("{}/mediaremote-adapter.pl", adapter.dir.display());
    let Ok(output) = std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", &pattern])
        .output()
    else {
        return 0;
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    predicate()
}

// REG-117: see docs/regressions.md
#[test]
fn an_artwork_sized_get_payload_is_drained_within_the_probe_budget() {
    // Both pipes exceed the OS pipe buffer. The old probe read them only after exit, so
    // the child blocked writing and every artwork-bearing `get` timed out.
    const BIG_GET: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command eq 'get') {
    my $padding = 'x' x 300_000;
    print STDERR 'e' x 100_000;
    print '{"title":"Big Probe","artist":"","playing":true,"bundleIdentifier":"test.browser","elapsedTime":4,"duration":120,"padding":"', $padding, '"}', "\n";
    exit 0;
}
exit 0;
"#;
    let adapter = StubAdapter::new_with_script("big-get", BIG_GET);
    let started = Instant::now();
    let snapshot = probe_now_playing_with_timeout(&adapter.paths(), Duration::from_secs(3))
        .expect("oversized get payload must be drained and parsed, not time out");
    assert_eq!(snapshot.track.title, "Big Probe");
    assert!((snapshot.track.position_secs - 4.0).abs() < 1e-9);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the probe took {:?}, over its budget",
        started.elapsed()
    );
}

fn memory_events(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> Vec<u64> {
    updates
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter_map(|update| match update {
                    MediaUpdate::HelperStatus(info)
                        if info.status == MediaHelperStatus::Active
                            && info.memory_bytes.is_some() =>
                    {
                        info.memory_bytes
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn shutdown_within(supervisor: SystemMediaSupervisor, timeout: Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        supervisor.shutdown();
        if tx.send(()).is_err() {
            // The test already timed out; nothing to notify.
        }
    });
    rx.recv_timeout(timeout).is_ok()
}

#[test]
fn injected_audio_starts_the_helper_without_coreaudio_and_samples_after_the_first_snapshot() {
    let adapter = StubAdapter::new("lifecycle");
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(60),
            idle_grace: Duration::from_millis(500),
            pause_grace: Duration::from_millis(800),
            memory_refresh: Duration::from_millis(1200),
            backoff_base: Duration::from_millis(80),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(1000),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    assert_eq!(
        supervisor.status().status,
        MediaHelperStatus::Idle,
        "an injected supervisor must start idle"
    );
    assert_eq!(
        helper_process_count(&adapter),
        0,
        "constructing the supervisor must not start the helper"
    );

    let recognized_started = Instant::now();
    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(5), || {
            supervisor.status().status == MediaHelperStatus::Active
        }),
        "injected sustained audio must start the helper; status={:?}",
        supervisor.status()
    );
    assert!(
        supervisor.status().memory_bytes.is_none(),
        "memory must not be sampled immediately after spawn (first snapshot arrives later)"
    );
    assert!(
        wait_until(Duration::from_secs(2), || helper_process_count(&adapter)
            == 1),
        "exactly one stub adapter process must be running while active"
    );

    assert!(
        wait_until(Duration::from_secs(5), || {
            updates.lock().is_ok_and(|guard| {
                guard.iter().any(|update| {
                    matches!(
                        update,
                        MediaUpdate::Playback { track, .. } if track.title == "Stub Browser Track"
                    )
                })
            })
        }),
        "the stub stream snapshot must reach the sink"
    );
    assert!(
        recognized_started.elapsed() <= Duration::from_millis(1500),
        "audio-started recognition took {:?}, over the 1.5 s target",
        recognized_started.elapsed()
    );

    assert!(
        wait_until(Duration::from_secs(3), || {
            supervisor
                .status()
                .memory_bytes
                .is_some_and(|bytes| bytes > 1_000_000)
        }),
        "the helper must report real memory after the first snapshot; status={:?}",
        supervisor.status()
    );
    let before_growth = supervisor.status().memory_bytes.expect("measured memory");
    assert!(
        before_growth > 1_000_000,
        "a helper sample must not be the immediate post-spawn ~0.1 MB value"
    );

    assert!(
        wait_until(Duration::from_secs(4), || {
            memory_events(&updates)
                .iter()
                .any(|bytes| *bytes > before_growth + 1_000_000)
        }),
        "active helper memory must refresh periodically after the first snapshot; \
         samples={:?}",
        memory_events(&updates)
    );

    supervisor.on_audio_output(false);
    assert!(
        wait_until(Duration::from_secs(4), || {
            supervisor.status().status == MediaHelperStatus::Idle
        }),
        "the helper must stop after the idle grace; status={:?}",
        supervisor.status()
    );
    assert!(
        wait_until(Duration::from_secs(3), || helper_process_count(&adapter)
            == 0),
        "no stub adapter process may remain after the idle stop"
    );

    assert!(
        shutdown_within(supervisor, Duration::from_secs(3)),
        "shutdown after idle must return promptly"
    );
}

#[test]
fn a_genuine_trigger_failure_surfaces_instead_of_being_masked() {
    let adapter = StubAdapter::new("failure");
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(200),
            pause_grace: Duration::from_millis(300),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 1,
            probe_timeout: Duration::from_millis(500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    // Point the supervisor at a complete-looking but broken adapter: the health check
    // script is replaced with one that exits non-zero.
    let broken = StubAdapter::new("broken");
    fs::write(
        broken.dir.join("mediaremote-adapter.pl"),
        b"#!/usr/bin/perl\nexit 3;\n",
    )
    .expect("write broken stub adapter");
    let broken_supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(broken.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(200),
            pause_grace: Duration::from_millis(300),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 1,
            probe_timeout: Duration::from_millis(500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(|_| {}),
    );

    broken_supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(4), || {
            broken_supervisor.status().status == MediaHelperStatus::Unavailable
        }),
        "a failed adapter health check must surface as Unavailable; status={:?}",
        broken_supervisor.status()
    );
    broken_supervisor.on_audio_output(true);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        broken_supervisor.status().status,
        MediaHelperStatus::Unavailable,
        "a failed adapter must fail closed instead of retrying forever"
    );
    broken_supervisor.shutdown();
    drop(broken);

    // The healthy supervisor is untouched by the other instance and still starts on a
    // second injected trigger. Shutting down while the helper is streaming must not
    // deadlock (the session consumes the one Stop message).
    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(5), || {
            supervisor.status().status == MediaHelperStatus::Active
        }),
        "a second injected trigger must still start the healthy supervisor"
    );
    assert!(
        shutdown_within(supervisor, Duration::from_secs(3)),
        "shutdown while the helper is active must return promptly"
    );
    assert_eq!(helper_process_count(&adapter), 0);
    assert!(
        updates.lock().is_ok_and(|guard| !guard.is_empty()),
        "helper status updates must reach the sink"
    );
}

fn playback_count(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> usize {
    updates
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter(|update| matches!(update, MediaUpdate::Playback { .. }))
                .count()
        })
        .unwrap_or(0)
}

fn cleared_count(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> usize {
    updates
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter(|update| matches!(update, MediaUpdate::Cleared { .. }))
                .count()
        })
        .unwrap_or(0)
}

fn artwork_count(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> usize {
    updates
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter(|update| matches!(update, MediaUpdate::Artwork { .. }))
                .count()
        })
        .unwrap_or(0)
}

/// Valid 1×1 transparent PNG; identical bytes deliberately stand in for a shared album cover.
const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

// REG-120: see docs/regressions.md
#[test]
fn a_same_cover_track_change_and_a_replay_after_clear_both_deliver_artwork() {
    let script = format!(
        r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command eq 'stream') {{
    my $a = '{{"title":"Same Cover A","artist":"M83","album":"Hurry Up","duration":120,"elapsedTime":3,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser","artworkData":"{ONE_PIXEL_PNG_B64}","artworkMimeType":"image/png"}}';
    my $b = '{{"title":"Same Cover B","artist":"M83","album":"Hurry Up","duration":120,"elapsedTime":1,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser","artworkData":"{ONE_PIXEL_PNG_B64}","artworkMimeType":"image/png"}}';
    print '{{"type":"data","diff":false,"payload":', $a, '}}', "\n";
    select undef, undef, undef, 0.2;
    print '{{"type":"data","diff":false,"payload":', $b, '}}', "\n";
    select undef, undef, undef, 0.2;
    print "null\n";
    select undef, undef, undef, 0.2;
    print '{{"type":"data","diff":false,"payload":', $a, '}}', "\n";
    while (1) {{ select undef, undef, undef, 0.2; }}
}}
exit 0;
"#
    );
    let adapter = StubAdapter::new_with_script("same-cover", &script);
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_secs(3),
            pause_grace: Duration::from_secs(3),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(800),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(5), || artwork_count(&updates) >= 3),
        "same-cover consecutive tracks and a replay after clear must each deliver artwork; \
         got {} artwork updates",
        artwork_count(&updates)
    );
    assert_eq!(
        cleared_count(&updates),
        1,
        "the null line after a delivered track is the one real source clear"
    );
    supervisor.on_audio_output(false);
    supervisor.shutdown();
}

// REG-126: see docs/regressions.md
#[test]
fn an_unreachable_artwork_url_never_delays_playback_metadata() {
    const URL_STREAM: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command eq 'stream') {
    my $track = '{"title":"URL Track","artist":"M83","duration":120,"elapsedTime":7,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser","artworkUrl":"https://192.0.2.1/cover.png","artworkMimeType":"image/png"}';
    print '{"type":"data","diff":false,"payload":', $track, '}', "\n";
    while (1) { select undef, undef, undef, 0.2; }
}
exit 0;
"#;
    let adapter = StubAdapter::new_with_script("url-unreachable", URL_STREAM);
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(500),
            pause_grace: Duration::from_millis(700),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(800),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    let started = Instant::now();
    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_millis(1500), || playback_count(&updates) > 0),
        "playback metadata must arrive while the artwork URL is unresolved"
    );
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "an unreachable cover blocked playback for {:?}",
        started.elapsed()
    );
    supervisor.on_audio_output(false);
    supervisor.shutdown();
}

#[test]
fn notch_probe_recovers_a_track_in_under_the_recognition_budget() {
    let adapter = StubAdapter::new("probe");
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(60),
            idle_grace: Duration::from_millis(200),
            pause_grace: Duration::from_millis(700),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(800),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    assert_eq!(helper_process_count(&adapter), 0);
    let started = Instant::now();
    supervisor.probe_now_playing();
    assert!(
        wait_until(Duration::from_secs(2), || {
            playback_count(&updates) > 0 && supervisor.status().status == MediaHelperStatus::Active
        }),
        "a notch probe must recognize a playing track; status={:?}",
        supervisor.status()
    );
    let recognized = started.elapsed();
    assert!(
        recognized <= Duration::from_millis(1500),
        "notch probe recognition took {recognized:?}, over the 1.5 s target"
    );
    assert!(
        wait_until(Duration::from_secs(2), || helper_process_count(&adapter)
            == 1),
        "the probe-found track must start exactly one streaming helper"
    );

    // A playing probe stays live while playing; when the audio edge goes away the bounded
    // pause grace stops the helper instead of holding the process forever.
    supervisor.on_audio_output(false);
    assert!(
        wait_until(Duration::from_secs(4), || {
            supervisor.status().status == MediaHelperStatus::Idle
        }),
        "probe-started helper must stop after the bounded grace; status={:?}",
        supervisor.status()
    );
    assert!(
        wait_until(Duration::from_secs(3), || helper_process_count(&adapter)
            == 0),
        "no adapter process may remain after the probe grace"
    );
    supervisor.shutdown();
}

#[test]
fn a_notch_probe_while_the_helper_is_streaming_refreshes_now_playing() {
    // The stream is event-driven and may sit on an old position. Opening the notch must
    // issue a fresh `get` even while the streaming helper already owns the session.
    const PROBE_WHILE_ACTIVE: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
my $stream_track = '{"title":"Stub Browser Track","artist":"Deterministic Channel","duration":120,"elapsedTime":3,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser"}';
if ($command eq 'get') {
    my $measured_micros = (time() - 2) * 1_000_000;
    print '{"title":"Stub Browser Track","artist":"Deterministic Channel","durationMicros":120000000,"elapsedTimeMicros":42000000,"timestampEpochMicros":', $measured_micros, ',"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser"}', "\n";
    exit 0;
}
if ($command eq 'stream') {
    print '{"type":"data","diff":false,"payload":', $stream_track, '}', "\n";
    while (1) { select undef, undef, undef, 0.5; }
}
exit 0;
"#;
    let adapter = StubAdapter::new_with_script("probe-while-active", PROBE_WHILE_ACTIVE);
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(400),
            pause_grace: Duration::from_millis(800),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(800),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(5), || {
            playback_count(&updates) > 0 && supervisor.status().status == MediaHelperStatus::Active
        }),
        "the streaming helper must deliver its first snapshot; status={:?}",
        supervisor.status()
    );

    supervisor.probe_now_playing();
    assert!(
        wait_until(Duration::from_secs(3), || {
            updates.lock().is_ok_and(|guard| {
                guard.iter().any(|update| match update {
                    MediaUpdate::Playback {
                        track,
                        measured_age_secs,
                        receipt_latency_secs,
                    } => {
                        (track.position_secs - 42.0).abs() < 1e-6
                            && measured_age_secs.is_some_and(|age| age > 1.5)
                            && *receipt_latency_secs >= 0.0
                    }
                    _ => false,
                })
            })
        }),
        "a notch probe while streaming must deliver a fresh position, advanced from the \
         adapter's measurement timestamp; updates={:?}",
        updates.lock().map(|guard| guard.len()).unwrap_or(0)
    );
    assert_eq!(
        supervisor.status().status,
        MediaHelperStatus::Active,
        "a refresh probe must not disturb the streaming helper"
    );

    supervisor.on_audio_output(false);
    supervisor.shutdown();
}

#[test]
fn paused_track_keeps_the_helper_for_the_pause_grace_then_stops_without_clearing() {
    let adapter = StubAdapter::new("pause-grace");
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(60),
            idle_grace: Duration::from_millis(200),
            pause_grace: Duration::from_millis(900),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(800),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(4), || {
            playback_count(&updates) > 0 && supervisor.status().status == MediaHelperStatus::Active
        }),
        "helper must start and deliver a snapshot"
    );
    assert_eq!(
        cleared_count(&updates),
        0,
        "a live track must not be reported as cleared"
    );

    let paused_at = Instant::now();
    supervisor.on_audio_output(false);
    assert!(
        wait_until(Duration::from_secs(4), || {
            supervisor.status().status == MediaHelperStatus::Idle
        }),
        "paused helper must stop after the pause grace; status={:?}",
        supervisor.status()
    );
    assert!(
        paused_at.elapsed() >= Duration::from_millis(700),
        "the pause grace must actually hold the helper, stopped after {:?}",
        paused_at.elapsed()
    );
    assert_eq!(
        cleared_count(&updates),
        0,
        "an idle helper stop is not a source clear and must not erase the current cover"
    );
    assert!(
        wait_until(Duration::from_secs(3), || helper_process_count(&adapter)
            == 0),
        "no adapter process may remain after the pause grace"
    );
    supervisor.shutdown();
}

#[test]
fn health_failures_back_off_then_start_a_healthy_stream() {
    let probe = StubAdapter::new("backoff-namespace");
    let health_file = probe.dir.join("health-attempts.log");
    let script = stub_script(Some(&health_file), 2);
    let adapter = StubAdapter::new_with_script("backoff", &script);
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(200),
            pause_grace: Duration::from_millis(400),
            memory_refresh: Duration::from_millis(300),
            backoff_base: Duration::from_millis(80),
            max_health_attempts: 3,
            probe_timeout: Duration::from_millis(500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(6), || {
            supervisor.status().status == MediaHelperStatus::Active && playback_count(&updates) > 0
        }),
        "a helper must recover after transient health failures; status={:?}",
        supervisor.status()
    );
    let attempts = fs::read_to_string(&health_file)
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0);
    assert!(
        attempts >= 3,
        "health checks must be retried with backoff before success (attempts={attempts})"
    );
    assert!(
        supervisor
            .status()
            .memory_bytes
            .is_some_and(|bytes| bytes > 1_000_000),
        "helper memory must be reported after the first real snapshot"
    );
    supervisor.shutdown();
    drop(adapter);
}

/// Child half of the abrupt-exit orphan test. It is a no-op unless the parent test sets
/// the environment marker and spawns this exact test in a fresh process.
#[test]
fn orphan_child_harness() {
    let Some(adapter_dir) = std::env::var_os("GLANCE_MEDIA_ORPHAN_ADAPTER") else {
        return;
    };
    let ready = PathBuf::from(
        std::env::var_os("GLANCE_MEDIA_ORPHAN_READY").expect("orphan ready marker path"),
    );
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(AdapterPaths::new(adapter_dir)),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_secs(30),
            pause_grace: Duration::from_secs(30),
            memory_refresh: Duration::from_millis(500),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(|_| {}),
    );
    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(5), || {
            supervisor.status().status == MediaHelperStatus::Active
        }),
        "orphan child helper must start"
    );
    fs::write(&ready, b"ready").expect("write orphan ready marker");
    std::thread::sleep(Duration::from_secs(120));
}

// REG-115: see docs/regressions.md
#[test]
fn abrupt_exit_leaves_no_orphan_adapter_process() {
    let adapter = StubAdapter::new("orphan");
    let ready = adapter.dir.join("orphan-ready");
    let exe = std::env::current_exe().expect("current test executable");
    let mut child = std::process::Command::new(exe)
        .args([
            "--exact",
            "orphan_child_harness",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("GLANCE_MEDIA_ORPHAN_ADAPTER", &adapter.dir)
        .env("GLANCE_MEDIA_ORPHAN_READY", &ready)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn orphan child test process");

    assert!(
        wait_until(Duration::from_secs(10), || {
            ready.exists() && helper_process_count(&adapter) == 1
        }),
        "orphan child must start exactly one adapter before it is killed"
    );

    // SIGKILL (Child::kill) gives the app no chance to run teardown; the parent-death
    // watchdog must still terminate the adapter.
    child.kill().expect("SIGKILL orphan child");
    drop(child.wait());
    assert!(
        wait_until(Duration::from_secs(5), || helper_process_count(&adapter)
            == 0),
        "parent-death watchdog must leave zero orphan adapter processes"
    );
}

// REG-115: see docs/regressions.md
#[test]
fn sigterm_exit_leaves_no_orphan_adapter_process() {
    let adapter = StubAdapter::new("sigterm");
    let ready = adapter.dir.join("sigterm-ready");
    let exe = std::env::current_exe().expect("current test executable");
    let mut child = std::process::Command::new(exe)
        .args([
            "--exact",
            "orphan_child_harness",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("GLANCE_MEDIA_ORPHAN_ADAPTER", &adapter.dir)
        .env("GLANCE_MEDIA_ORPHAN_READY", &ready)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn sigterm child test process");

    assert!(
        wait_until(Duration::from_secs(10), || {
            ready.exists() && helper_process_count(&adapter) == 1
        }),
        "sigterm child must start exactly one adapter before termination"
    );
    let status = std::process::Command::new("/bin/kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("send SIGTERM");
    assert!(status.success(), "SIGTERM must be delivered");
    drop(child.wait());
    assert!(
        wait_until(Duration::from_secs(5), || helper_process_count(&adapter)
            == 0),
        "a SIGTERM exit must not leave an orphan adapter process"
    );
}

#[test]
fn a_helper_restart_that_starts_with_a_null_clear_retains_the_previous_session() {
    let script = stub_script(None, 0).replace(
        "if ($command eq 'stream') {\n",
        "if ($command eq 'stream') {\n    print 'null', \"\\n\";\n    select undef, undef, undef, 0.15;\n",
    );
    let adapter = StubAdapter::new_with_script("leading-null", &script);
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(300),
            pause_grace: Duration::from_millis(500),
            memory_refresh: Duration::from_millis(300),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(300),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(4), || playback_count(&updates) > 0),
        "restarted helper must still deliver its first real snapshot"
    );
    assert_eq!(
        cleared_count(&updates),
        0,
        "a null line at helper start must not clear the cover retained from before the restart"
    );
    supervisor.on_audio_output(false);
    supervisor.shutdown();
}

#[test]
fn arbitrary_audio_without_a_now_playing_track_stops_after_confirmation() {
    const SILENT_STREAM: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command =~ /TestClient/ || $command eq 'test') { exit 0; }
if ($command eq 'get') { print "null\n"; exit 0; }
if ($command eq 'stream') {
    while (1) { select undef, undef, undef, 0.2; }
}
exit 0;
"#;
    let adapter = StubAdapter::new_with_script("silent-audio", SILENT_STREAM);
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(adapter.paths()),
        HelperTimings {
            sustained_output: Duration::from_millis(40),
            idle_grace: Duration::from_millis(150),
            pause_grace: Duration::from_millis(300),
            memory_refresh: Duration::from_millis(200),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(400),
            confirm_timeout: Duration::from_millis(350),
            audio_stop_verify: Duration::from_millis(200),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        }),
    );

    supervisor.on_audio_output(true);
    assert!(
        wait_until(Duration::from_secs(3), || {
            supervisor.status().status == MediaHelperStatus::Active
        }),
        "sustained non-system audio starts the lazy helper"
    );
    let started = Instant::now();
    assert!(
        wait_until(Duration::from_secs(3), || {
            supervisor.status().status == MediaHelperStatus::Idle
        }),
        "arbitrary audio without a track must not hold the helper; status={:?}",
        supervisor.status()
    );
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "the confirmation window must be allowed to prove no track exists"
    );
    assert!(
        wait_until(Duration::from_secs(2), || helper_process_count(&adapter)
            == 0),
        "no adapter process may remain after the confirmation stop"
    );
    assert_eq!(
        cleared_count(&updates),
        0,
        "no now-playing track was ever shown, so no source clear should be emitted"
    );
    supervisor.shutdown();
}
