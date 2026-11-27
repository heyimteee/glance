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
use glance_macos::media_adapter::{AdapterPaths, HelperTimings, SystemMediaSupervisor};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct StubAdapter {
    dir: PathBuf,
}

impl StubAdapter {
    fn new(tag: &str) -> Self {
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
        fs::write(dir.join("mediaremote-adapter.pl"), STUB_SCRIPT).expect("write stub adapter");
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
if ($command eq 'test') { exit 0; }
if ($command eq 'get') { print $track, "\n"; exit 0; }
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
            memory_refresh: Duration::from_millis(1200),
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
            memory_refresh: Duration::from_millis(500),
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
            memory_refresh: Duration::from_millis(500),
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
