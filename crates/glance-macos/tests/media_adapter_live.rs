//! Live macOS Browser & System Media adapter tests (`harness = false` on main thread).
//!
//! Verifies the vendored BSD-3 adapter health check, real browser `get`/`stream`
//! metadata, the lazy helper lifecycle (start only after injected sustained audio,
//! stop after idle grace, no process remains), the CoreAudio trigger with `afplay`,
//! fail-closed health behavior, and a non-disruptive transport smoke.

#[cfg(target_os = "macos")]
fn main() {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use glance_core::media::MediaCommand;
    use glance_core::media_adapter::MediaHelperStatus;
    use glance_macos::audio_activity::AudioActivityMonitor;
    use glance_macos::media::{MediaMonitor, MediaUpdate};
    use glance_macos::media_adapter::{
        AdapterPaths, HelperTimings, SystemMediaSupervisor, health_check, probe_now_playing,
    };

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor/mediaremote-adapter");
    let paths = AdapterPaths::new(&root);
    assert!(
        paths.is_complete(),
        "vendored adapter missing at {}",
        root.display()
    );

    // 1. Health check through Apple's signed Perl.
    health_check(&paths).expect("adapter health check must pass");
    eprintln!("media_adapter_live: health check OK");

    // 2. Real browser now-playing `get` (Helium on the reference Mac).
    let live_state = match probe_now_playing(&paths) {
        Ok(snapshot) => {
            let track = &snapshot.track;
            eprintln!(
                "media_adapter_live: get OK bundle={:?} label={:?} title={:?} artist={:?} duration={:.1}s position={:.1}s playing={:?} artwork={:?}",
                track.source_bundle_id,
                track.source_label,
                track.title,
                track.artist,
                track.duration_secs,
                track.position_secs,
                track.playback_state,
                snapshot.artwork.as_ref().map(|art| art.width),
            );
            Some(track.playback_state)
        }
        Err(reason) => {
            eprintln!("media_adapter_live: no live now-playing track ({reason})");
            if std::env::var_os("GLANCE_REQUIRE_LIVE_NOW_PLAYING").is_some() {
                panic!("expected a live browser now-playing track: {reason}");
            }
            None
        }
    };

    // 3. Lazy supervisor lifecycle: sustained output -> streaming -> idle stop.
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new(
        true,
        Some(paths.clone()),
        HelperTimings {
            sustained_output: Duration::from_millis(250),
            idle_grace: Duration::from_millis(600),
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
        "constructing the supervisor must not start the helper"
    );
    assert_eq!(helper_process_count(), 0, "no helper at idle");

    supervisor.on_audio_output(true);
    let active = wait_for_status(
        &supervisor,
        |status| status == MediaHelperStatus::Active,
        Duration::from_secs(8),
    );
    assert!(
        active,
        "helper must become active after sustained audio; status={:?}",
        supervisor.status()
    );
    assert!(
        wait_until(Duration::from_secs(5), || helper_process_count() > 0),
        "adapter process must be running while active"
    );

    let memory = wait_for_status(
        &supervisor,
        |_| supervisor.status().memory_bytes.is_some(),
        Duration::from_secs(8),
    );
    assert!(memory, "active helper must report measured memory");
    let active_status = supervisor.status();
    let active_memory_mb = active_status.memory_mb().unwrap_or(0.0);
    eprintln!(
        "media_adapter_live: helper active rss={:.1} MB status={active_status:?}",
        active_memory_mb
    );
    assert!(active_memory_mb > 0.0 && active_memory_mb < 256.0);

    if live_state.is_some() {
        assert!(
            wait_until(Duration::from_secs(6), || {
                updates.lock().is_ok_and(|guard| {
                    guard
                        .iter()
                        .any(|update| matches!(update, MediaUpdate::Playback { .. }))
                })
            }),
            "adapter stream must deliver a parsed playback snapshot"
        );
    } else {
        eprintln!("media_adapter_live: skipping stream playback assertion (no live track)");
    }

    supervisor.on_audio_output(false);
    let idle = wait_for_status(
        &supervisor,
        |status| status == MediaHelperStatus::Idle,
        Duration::from_secs(6),
    );
    assert!(
        idle,
        "helper must stop after the idle grace; status={:?}",
        supervisor.status()
    );
    assert!(
        wait_until(Duration::from_secs(4), || helper_process_count() == 0),
        "no adapter process may remain when idle"
    );
    eprintln!("media_adapter_live: helper stopped after idle grace, zero processes");
    supervisor.shutdown();

    // 4. Fail closed when the adapter is incomplete; no endless retries.
    let bogus_root = std::env::temp_dir().join("glance-t21-missing-adapter");
    let bogus = SystemMediaSupervisor::new(
        true,
        Some(AdapterPaths::new(&bogus_root)),
        HelperTimings {
            sustained_output: Duration::from_millis(50),
            idle_grace: Duration::from_millis(100),
        },
        Arc::new(|_| {}),
    );
    bogus.on_audio_output(true);
    assert!(
        wait_for_status(
            &bogus,
            |status| status == MediaHelperStatus::Unavailable,
            Duration::from_secs(4),
        ),
        "missing adapter must fail closed with Unavailable"
    );
    bogus.on_audio_output(true);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        bogus.status().status,
        MediaHelperStatus::Unavailable,
        "failed adapter must not retry forever"
    );
    bogus.set_enabled(false);
    assert_eq!(bogus.status().status, MediaHelperStatus::Disabled);
    drop(bogus);

    // 5. CoreAudio process-output listener triggers on real `afplay` output.
    let (audio_tx, audio_rx) = std::sync::mpsc::channel();
    let monitor =
        AudioActivityMonitor::install(Arc::new(move |active| if audio_tx.send(active).is_err() {}))
            .expect("CoreAudio output listener must install");
    let was_active = monitor.is_active();
    let mut afplay = Command::new("/usr/bin/afplay")
        .arg("/System/Library/Sounds/Blow.aiff")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("play a real system sound");
    let mut saw_true = was_active || wait_for_channel(&audio_rx, true, Duration::from_secs(4));
    assert!(
        saw_true,
        "CoreAudio listener must observe non-system audio output"
    );
    drop(afplay.wait());
    if !was_active {
        saw_true = wait_for_channel(&audio_rx, false, Duration::from_secs(4));
        assert!(saw_true, "CoreAudio listener must observe audio stopping");
    }
    drop(monitor);
    eprintln!("media_adapter_live: CoreAudio afplay trigger OK (initially active={was_active})");

    // 6. Transport smoke through the existing MediaRemote command path, matching the
    //    current playback state so playback is not disturbed.
    let transport_updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let transport_sink = Arc::clone(&transport_updates);
    let mut media_monitor = MediaMonitor::new(
        true,
        Arc::new(move |update| {
            if let Ok(mut guard) = transport_sink.lock() {
                guard.push(update);
            }
        }),
    );
    if let Some(state) = live_state {
        use glance_core::media::PlaybackState;
        let command = if state == PlaybackState::Playing {
            MediaCommand::Play
        } else {
            MediaCommand::Pause
        };
        media_monitor.send_command(glance_core::media::MediaProvider::MediaRemote, command);
        std::thread::sleep(Duration::from_millis(400));
        eprintln!("media_adapter_live: MediaRemote transport smoke OK ({command:?})");
    }
    media_monitor.shutdown();
    assert!(
        wait_until(Duration::from_secs(4), || helper_process_count() == 0),
        "no adapter process after monitor shutdown"
    );

    // 7. Status events reached the sink.
    assert!(
        updates.lock().is_ok_and(|guard| {
            guard
                .iter()
                .any(|update| matches!(update, MediaUpdate::HelperStatus(_)))
        }) || transport_updates.lock().is_ok_and(|guard| {
            guard
                .iter()
                .any(|update| matches!(update, MediaUpdate::HelperStatus(_)))
        }),
        "helper lifecycle status must be delivered to the UI sink"
    );

    eprintln!(
        "media_adapter_live OK: active_memory_mb={active_memory_mb:.1}, live_track={}",
        live_state.is_some()
    );
}

#[cfg(target_os = "macos")]
fn wait_until(timeout: std::time::Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    predicate()
}

#[cfg(target_os = "macos")]
fn wait_for_status(
    supervisor: &glance_macos::media_adapter::SystemMediaSupervisor,
    predicate: impl Fn(glance_core::media_adapter::MediaHelperStatus) -> bool,
    timeout: std::time::Duration,
) -> bool {
    wait_until(timeout, || predicate(supervisor.status().status))
}

#[cfg(target_os = "macos")]
fn wait_for_channel(
    rx: &std::sync::mpsc::Receiver<bool>,
    expected: bool,
    timeout: std::time::Duration,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(active) if active == expected => return true,
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
    false
}

#[cfg(target_os = "macos")]
fn helper_process_count() -> usize {
    let Ok(output) = std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", "mediaremote-adapter.pl"])
        .output()
    else {
        return 0;
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
}

#[cfg(not(target_os = "macos"))]
fn main() {}
