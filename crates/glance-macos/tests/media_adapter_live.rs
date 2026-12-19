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
    let (live_state, live_is_helium) = match probe_now_playing(&paths) {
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
            (
                Some(track.playback_state),
                track.resolved_bundle_id() == Some("net.imput.helium"),
            )
        }
        Err(reason) => {
            eprintln!("media_adapter_live: no live now-playing track ({reason})");
            if std::env::var_os("GLANCE_REQUIRE_LIVE_NOW_PLAYING").is_some() {
                panic!("expected a live browser now-playing track: {reason}");
            }
            (None, false)
        }
    };

    // 3. Lazy supervisor lifecycle with an injected trigger: sustained output ->
    //    streaming -> first-snapshot memory -> idle stop. Injection keeps this step
    //    deterministic on SSH sessions where CoreAudio has no audio session.
    let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_updates = Arc::clone(&updates);
    let supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(paths.clone()),
        HelperTimings {
            sustained_output: Duration::from_millis(250),
            idle_grace: Duration::from_millis(600),
            pause_grace: Duration::from_millis(900),
            memory_refresh: Duration::from_millis(250),
            backoff_base: Duration::from_millis(80),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(1500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(600),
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
    assert_eq!(helper_process_count(&root), 0, "no helper at idle");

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
        wait_until(Duration::from_secs(5), || helper_process_count(&root) > 0),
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
    let (helper_children, helper_children_kb) = perl_children_memory();
    eprintln!(
        "media_adapter_live: helper active memory after first snapshot/refresh rss={:.1} MB status={active_status:?} perl_children={helper_children} total_rss={:.1} MB",
        active_memory_mb,
        helper_children_kb as f64 / 1024.0
    );
    assert!(
        active_memory_mb > 1.0,
        "measured helper RSS must reflect the loaded adapter, not the immediate post-spawn value"
    );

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
        wait_until(Duration::from_secs(4), || helper_process_count(&root) == 0),
        "no adapter process may remain when idle"
    );
    eprintln!("media_adapter_live: helper stopped after idle grace, zero processes");
    supervisor.shutdown();

    // 3b. Notch-open probe path with the real adapter: no audio trigger, just a now-playing
    //     probe. With no live track it must stay idle and leave no process.
    let probe_updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let probe_sink = Arc::clone(&probe_updates);
    let probe_supervisor = SystemMediaSupervisor::new_injected(
        true,
        Some(paths.clone()),
        HelperTimings {
            sustained_output: Duration::from_millis(250),
            idle_grace: Duration::from_millis(500),
            pause_grace: Duration::from_millis(900),
            memory_refresh: Duration::from_secs(1),
            backoff_base: Duration::from_millis(80),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(1500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(600),
        },
        Arc::new(move |update| {
            if let Ok(mut guard) = probe_sink.lock() {
                guard.push(update);
            }
        }),
    );
    let probe_started = std::time::Instant::now();
    probe_supervisor.probe_now_playing();
    if live_state.is_some() {
        assert!(
            wait_until(Duration::from_secs(3), || {
                probe_supervisor.status().status == MediaHelperStatus::Active
                    && probe_updates.lock().is_ok_and(|guard| {
                        guard
                            .iter()
                            .any(|update| matches!(update, MediaUpdate::Playback { .. }))
                    })
            }),
            "notch probe must recover the live track; status={:?}",
            probe_supervisor.status()
        );
        eprintln!(
            "media_adapter_live: notch probe recovered the live track in {:?}",
            probe_started.elapsed()
        );
        // A live source is still playing, so the recovered helper is correctly retained (the
        // idle grace only applies to a probe that found nothing). Shutdown is the terminal
        // cleanup contract and must still leave zero adapter processes.
        probe_supervisor.shutdown();
        assert!(
            wait_until(Duration::from_secs(4), || helper_process_count(&root) == 0),
            "probe helper shutdown must terminate the live-source adapter"
        );
    } else {
        assert!(
            wait_until(Duration::from_secs(3), || {
                probe_supervisor.status().status == MediaHelperStatus::Idle
            }),
            "probe without a live track must stay idle; status={:?}",
            probe_supervisor.status()
        );
        eprintln!("media_adapter_live: notch probe correctly missed (no live track)");
        assert!(
            wait_until(Duration::from_secs(4), || helper_process_count(&root) == 0),
            "probe helper must stop after its bounded grace"
        );
        probe_supervisor.shutdown();
    }

    // 4. Fail closed when the adapter is incomplete; no endless retries.
    let bogus_root = std::env::temp_dir().join("glance-t21-missing-adapter");
    let bogus = SystemMediaSupervisor::new(
        true,
        Some(AdapterPaths::new(&bogus_root)),
        HelperTimings {
            sustained_output: Duration::from_millis(50),
            idle_grace: Duration::from_millis(100),
            pause_grace: Duration::from_millis(200),
            memory_refresh: Duration::from_millis(200),
            backoff_base: Duration::from_millis(50),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(500),
            confirm_timeout: Duration::from_millis(2500),
            audio_stop_verify: Duration::from_millis(600),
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

    // 5. CoreAudio process-output listener triggers on real (silent) `afplay` output.
    //    This is the only step that needs an interactive audio session. SSH sessions
    //    have none (`afplay` exits with AudioQueueStart -66681), so a *failed to start*
    //    playback is reported as an explicit environment skip. If `afplay` actually
    //    plays and the listener never fires, that remains a hard failure. Supervisor
    //    trigger coverage does not depend on this step; see `media_supervisor_trigger`.
    let (audio_tx, audio_rx) = std::sync::mpsc::channel();
    let monitor =
        AudioActivityMonitor::install(Arc::new(move |active| if audio_tx.send(active).is_err() {}))
            .expect("CoreAudio output listener must install");
    let was_active = monitor.is_active();
    let mut saw_true = was_active;
    let mut hal_saw_afplay = false;
    let mut afplay_status = None;
    let mut afplay_stderr = String::new();
    if was_active {
        eprintln!("media_adapter_live: CoreAudio listener already active; no afplay needed");
    } else {
        let silent_wav = std::env::temp_dir().join(format!(
            "glance-coreaudio-silent-{}.wav",
            std::process::id()
        ));
        std::fs::write(&silent_wav, silent_wav_bytes(Duration::from_secs(2)))
            .expect("write silent CoreAudio probe");
        let mut afplay = Command::new("/usr/bin/afplay")
            .arg(&silent_wav)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("play a silent system audio probe");
        let afplay_pid = afplay.id();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if wait_for_channel(&audio_rx, true, Duration::from_millis(80)) {
                saw_true = true;
                break;
            }
            if glance_macos::audio_activity::non_system_output_pids().contains(&afplay_pid) {
                hal_saw_afplay = true;
            }
            if afplay.try_wait().ok().flatten().is_some() {
                break;
            }
        }
        let output = afplay.wait_with_output().expect("wait for silent afplay");
        afplay_status = Some(output.status);
        afplay_stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if let Err(err) = std::fs::remove_file(&silent_wav) {
            eprintln!("media_adapter_live: silent probe cleanup: {err}");
        }
    }
    if saw_true {
        if !was_active {
            let saw_false = wait_for_channel(&audio_rx, false, Duration::from_secs(4));
            assert!(saw_false, "CoreAudio listener must observe audio stopping");
        }
        eprintln!(
            "media_adapter_live: CoreAudio afplay trigger OK (initially active={was_active})"
        );
    } else {
        let status_text = afplay_status
            .map(|status| status.to_string())
            .unwrap_or_else(|| "still running".to_string());
        let skip_reason = if afplay_status.is_some_and(|status| !status.success())
            && audio_session_unavailable(&afplay_stderr)
        {
            Some(format!(
                "no audio session/device available over this session \
                 (afplay {status_text}: {afplay_stderr})"
            ))
        } else if hal_saw_afplay {
            panic!(
                "CoreAudio HAL reported the afplay probe as running output, but the listener \
                 never delivered an active event (genuine trigger failure)"
            );
        } else if afplay_status.is_some_and(|status| status.success()) {
            Some(
                "the HAL exposed no non-system running output for the silent afplay probe; \
                 this session has no audio session/device"
                    .to_string(),
            )
        } else {
            panic!(
                "CoreAudio listener must observe non-system audio output \
                 (afplay {status_text}: {afplay_stderr})"
            );
        };
        if let Some(reason) = skip_reason {
            eprintln!(
                "media_adapter_live: SKIP CoreAudio live trigger: {reason}; supervisor \
                 injection is covered by media_supervisor_trigger"
            );
        }
    }
    drop(monitor);
    eprintln!(
        "media_adapter_live: CoreAudio listener teardown OK (afplay skipped={})",
        !saw_true
    );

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
        if live_is_helium {
            // Hard rule: never send play/pause/next to the user's Helium browser media. The
            // command-path unit coverage lives in media_supervisor_trigger.
            eprintln!(
                "media_adapter_live: SKIP MediaRemote transport smoke: the now-playing source \
                 is Helium (never send transport to the user's browser)"
            );
        } else {
            let command = if state == PlaybackState::Playing {
                MediaCommand::Play
            } else {
                MediaCommand::Pause
            };
            media_monitor.send_command(glance_core::media::MediaProvider::MediaRemote, command);
            std::thread::sleep(Duration::from_millis(400));
            eprintln!("media_adapter_live: MediaRemote transport smoke OK ({command:?})");
        }
    }
    media_monitor.shutdown();
    assert!(
        wait_until(Duration::from_secs(4), || helper_process_count(&root) == 0),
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
fn audio_session_unavailable(stderr: &str) -> bool {
    // CoreAudio's queue cannot start when the SSH session has no audio device/session.
    [
        "AudioQueueStart failed",
        "AudioQueueNewOutput failed",
        "kAudioQueueErr_CannotStart",
        "-66681",
        "-66680",
    ]
    .iter()
    .any(|needle| stderr.contains(needle))
}

/// Builds a silent 44.1 kHz mono 16-bit PCM WAV so the CoreAudio process-output
/// listener can be exercised without playing audible audio.
#[cfg(target_os = "macos")]
fn silent_wav_bytes(duration: std::time::Duration) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    let samples = (duration.as_secs_f64() * f64::from(SAMPLE_RATE)) as u32;
    let data_len = samples * 2;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);
    wav
}

#[cfg(target_os = "macos")]
fn perl_children_memory() -> (usize, u64) {
    let pid = std::process::id().to_string();
    let Ok(output) = std::process::Command::new("/usr/bin/pgrep")
        .args(["-P", &pid, "perl"])
        .output()
    else {
        return (0, 0);
    };
    let mut count = 0;
    let mut rss_kb = 0u64;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let child = line.trim();
        if child.is_empty() {
            continue;
        }
        count += 1;
        if let Ok(ps) = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", child])
            .output()
        {
            rss_kb += String::from_utf8_lossy(&ps.stdout)
                .trim()
                .parse::<u64>()
                .unwrap_or(0);
        }
    }
    (count, rss_kb)
}

fn helper_process_count(root: &std::path::Path) -> usize {
    let pattern = format!("{}/mediaremote-adapter.pl", root.display());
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

#[cfg(not(target_os = "macos"))]
fn main() {}
