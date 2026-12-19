//! Event-driven media helper policy (#134): native-source suppression, one probe per
//! audio/idle transition, bounded pause grace, and structured helper error logging.
//!
//! Every test drives the pure `MediaSession` / `MediaHelperController` through a stub
//! `HelperDriver`, so zero real `/usr/bin/perl` helper processes are spawned.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use glance_core::diag;
use glance_core::media::{MediaProvider, SourceHealth};
use glance_core::media_session::{
    HelperDriver, MEDIA_SESSION_PAUSE_GRACE, MediaGraceKind, MediaHelperController,
    MediaSessionAction, MediaSessionEvent, MediaSessionPhase, MediaSessionPlayback, MediaSource,
};

struct StubDriver {
    probe_result: Result<bool, String>,
    start_result: Result<(), String>,
    probes: usize,
    starts: usize,
    stops: usize,
}

impl StubDriver {
    fn playing() -> Self {
        Self {
            probe_result: Ok(true),
            start_result: Ok(()),
            probes: 0,
            starts: 0,
            stops: 0,
        }
    }

    fn missing() -> Self {
        Self {
            probe_result: Ok(false),
            start_result: Ok(()),
            probes: 0,
            starts: 0,
            stops: 0,
        }
    }

    fn with_errors(probe_error: &str, start_error: &str) -> Self {
        Self {
            probe_result: Err(probe_error.to_string()),
            start_result: Err(start_error.to_string()),
            probes: 0,
            starts: 0,
            stops: 0,
        }
    }
}

impl HelperDriver for StubDriver {
    fn probe(&mut self) -> Result<bool, String> {
        self.probes += 1;
        self.probe_result.clone()
    }

    fn start(&mut self) -> Result<(), String> {
        self.starts += 1;
        self.start_result.clone()
    }

    fn stop(&mut self) {
        self.stops += 1;
    }

    fn health(&self) -> SourceHealth {
        SourceHealth::Healthy
    }
}

#[test]
fn native_covering_suppresses_hover_probes_and_helper_starts() {
    let mut controller = MediaHelperController::new(StubDriver::playing());
    assert!(
        controller
            .handle(MediaSessionEvent::NativeSourceCovering(true))
            .is_empty()
    );

    for _ in 0..10 {
        let actions = controller.handle(MediaSessionEvent::NotchProbe);
        assert!(
            actions.is_empty(),
            "hover with native playback must emit zero actions: {actions:?}"
        );
    }

    assert_eq!(
        controller.driver().probes,
        0,
        "zero probes while native covers"
    );
    assert_eq!(
        controller.driver().starts,
        0,
        "zero helper starts while native covers"
    );
    assert_eq!(controller.session().phase(), MediaSessionPhase::Idle);
}

#[test]
fn sustained_audio_while_native_covers_starts_zero_helpers() {
    let mut controller = MediaHelperController::new(StubDriver::playing());
    controller.handle(MediaSessionEvent::NativeSourceCovering(true));
    controller.handle(MediaSessionEvent::AudioOutput { active: true });
    let actions = controller.handle(MediaSessionEvent::AudioSustained);

    assert!(
        actions.is_empty(),
        "sustained audio covered by a native source must emit nothing: {actions:?}"
    );
    assert_eq!(controller.driver().probes, 0);
    assert_eq!(controller.driver().starts, 0);
    assert_eq!(controller.session().phase(), MediaSessionPhase::Idle);

    // If a helper is already active with no browser track when native coverage begins,
    // the session disarm cleanly into the bounded idle grace instead of lingering.
    let mut active = MediaHelperController::new(StubDriver::playing());
    assert_eq!(
        active.handle(MediaSessionEvent::AudioSustained),
        vec![MediaSessionAction::StartHelper]
    );
    assert_eq!(active.driver().starts, 1);
    let covered = active.handle(MediaSessionEvent::NativeSourceCovering(true));
    assert!(
        covered.iter().any(|action| matches!(
            action,
            MediaSessionAction::ArmGrace {
                kind: MediaGraceKind::Idle,
                ..
            }
        )),
        "active helper with no track must arm idle grace on native coverage: {covered:?}"
    );
    assert_eq!(
        active.session().phase(),
        MediaSessionPhase::Grace {
            kind: MediaGraceKind::Idle
        }
    );
    assert_eq!(
        active.handle(MediaSessionEvent::AudioSustained),
        Vec::<MediaSessionAction>::new(),
        "native coverage must not revive the helper from idle grace"
    );
    assert_eq!(active.driver().starts, 1);
    assert_eq!(
        active.handle(MediaSessionEvent::GraceElapsed),
        vec![MediaSessionAction::StopHelper]
    );
    assert_eq!(active.driver().stops, 1);
}

#[test]
fn browser_playback_gets_at_most_one_probe_per_transition_and_probes_again_after_one() {
    let mut controller = MediaHelperController::new(StubDriver::playing());

    // Five notch opens/hovers while the helper is idle/active in one audio/idle window.
    for _ in 0..5 {
        controller.handle(MediaSessionEvent::NotchProbe);
    }
    assert_eq!(
        controller.driver().probes,
        1,
        "at most one probe per audio/idle transition"
    );
    assert_eq!(controller.driver().starts, 1);

    // A real snapshot and audio transition end the helper through the bounded pause grace.
    controller.handle(MediaSessionEvent::Snapshot { playing: true });
    assert_eq!(
        controller.handle(MediaSessionEvent::AudioOutput { active: false }),
        vec![MediaSessionAction::ArmGrace {
            kind: MediaGraceKind::Pause,
            delay: MEDIA_SESSION_PAUSE_GRACE,
        }]
    );
    assert_eq!(
        controller.handle(MediaSessionEvent::GraceElapsed),
        vec![MediaSessionAction::StopHelper]
    );
    assert_eq!(controller.session().phase(), MediaSessionPhase::Idle);
    assert_eq!(controller.driver().stops, 1);

    // After the real transition back to Idle, the next open probes once again.
    controller.handle(MediaSessionEvent::NotchProbe);
    assert_eq!(controller.driver().probes, 2);
    assert_eq!(controller.driver().starts, 2);
}

#[test]
fn an_idle_probe_is_consumed_until_a_real_transition_and_force_probe_bypasses_it() {
    let mut controller = MediaHelperController::new(StubDriver::missing());
    for _ in 0..5 {
        controller.handle(MediaSessionEvent::NotchProbe);
    }
    assert_eq!(controller.driver().probes, 1);
    assert_eq!(controller.driver().starts, 0);
    assert_eq!(controller.session().phase(), MediaSessionPhase::Idle);
    assert!(controller.session().probe_consumed_in_idle_window());

    // ForceProbe is the explicit recovery path and bypasses the idle-window latch.
    assert_eq!(
        controller.handle(MediaSessionEvent::ForceProbe),
        vec![MediaSessionAction::ProbeNowPlaying]
    );
    assert_eq!(controller.driver().probes, 2);
    assert_eq!(controller.session().phase(), MediaSessionPhase::Idle);

    // The latch remains spent for ordinary notch opens in the same idle window.
    controller.handle(MediaSessionEvent::NotchProbe);
    assert_eq!(controller.driver().probes, 2);

    // Audio output is a real transition and resets the latch for the next open.
    controller.handle(MediaSessionEvent::AudioOutput { active: true });
    assert!(!controller.session().probe_consumed_in_idle_window());
    controller.handle(MediaSessionEvent::AudioOutput { active: false });
    controller.handle(MediaSessionEvent::NotchProbe);
    assert_eq!(controller.driver().probes, 3);

    // Clearing native coverage is another real transition that re-arms the latch.
    let mut rearm = MediaHelperController::new(StubDriver::missing());
    rearm.handle(MediaSessionEvent::NotchProbe);
    assert!(rearm.session().probe_consumed_in_idle_window());
    rearm.handle(MediaSessionEvent::NativeSourceCovering(true));
    rearm.handle(MediaSessionEvent::NativeSourceCovering(false));
    assert!(!rearm.session().probe_consumed_in_idle_window());
    rearm.handle(MediaSessionEvent::NotchProbe);
    assert_eq!(rearm.driver().probes, 2);

    // A stopped session suppresses even ForceProbe.
    let mut stopped = MediaHelperController::new(StubDriver::playing());
    stopped.handle(MediaSessionEvent::Disabled);
    assert!(stopped.handle(MediaSessionEvent::ForceProbe).is_empty());
    assert_eq!(stopped.driver().probes, 0);
}

#[test]
fn paused_browser_media_stays_active_through_pause_grace_and_stops_on_grace_elapsed() {
    assert_eq!(MEDIA_SESSION_PAUSE_GRACE, Duration::from_secs(30));

    let mut controller = MediaHelperController::new(StubDriver::playing());
    assert_eq!(
        controller.handle(MediaSessionEvent::AudioSustained),
        vec![MediaSessionAction::StartHelper]
    );
    assert_eq!(controller.driver().starts, 1);
    assert!(
        controller
            .handle(MediaSessionEvent::Snapshot { playing: false })
            .is_empty()
    );
    assert!(controller.session().track_loaded());
    assert_eq!(
        controller.session().playback(),
        MediaSessionPlayback::Paused
    );

    assert_eq!(
        controller.handle(MediaSessionEvent::AudioOutput { active: false }),
        vec![MediaSessionAction::ArmGrace {
            kind: MediaGraceKind::Pause,
            delay: Duration::from_secs(30),
        }]
    );
    assert_eq!(
        controller.session().phase(),
        MediaSessionPhase::Grace {
            kind: MediaGraceKind::Pause
        }
    );
    assert!(controller.session().phase().is_active());
    assert!(controller.session().track_loaded());
    assert_eq!(controller.driver().stops, 0);

    // Still paused and loaded within the grace window: no early stop.
    assert!(
        controller
            .handle(MediaSessionEvent::Snapshot { playing: false })
            .is_empty()
    );
    assert_eq!(controller.driver().stops, 0);
    assert!(controller.session().phase().is_active());

    assert_eq!(
        controller.handle(MediaSessionEvent::GraceElapsed),
        vec![MediaSessionAction::StopHelper]
    );
    assert_eq!(controller.driver().stops, 1);
    assert_eq!(controller.session().phase(), MediaSessionPhase::Idle);
    assert!(!controller.session().track_loaded());
}

#[test]
fn helper_errors_log_structured_media_helper_warnings() {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "glance-media-helper-diag-{}-{id}",
        std::process::id()
    ));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).expect("create temp diag dir");
    let log_path: PathBuf = dir.join("Glance.log");
    assert!(
        diag::start(diag::Config::new(&log_path)),
        "test process starts its diagnostic log once"
    );

    let mut probe_error =
        MediaHelperController::new(StubDriver::with_errors("probe failed safely", "never"));
    probe_error.handle(MediaSessionEvent::ForceProbe);

    let mut start_error = MediaHelperController::with_enabled(
        true,
        StubDriver {
            probe_result: Ok(true),
            start_result: Err("failed to launch adapter: private-path".to_string()),
            probes: 0,
            starts: 0,
            stops: 0,
        },
    );
    start_error.handle(MediaSessionEvent::NotchProbe);

    assert!(
        diag::flush(Duration::from_secs(2)),
        "diagnostic writer must flush"
    );
    let raw = fs::read_to_string(&log_path).expect("read diagnostic log");
    assert!(
        raw.contains("lvl=warn code=media.helper"),
        "helper errors must be structured warnings: {raw}"
    );
    assert!(
        raw.contains("stage=probe kind=probe_failed"),
        "probe failure fields missing: {raw}"
    );
    assert!(
        raw.contains("stage=start kind=start_failed"),
        "start failure fields missing: {raw}"
    );
    assert!(
        raw.contains("detail=h:"),
        "free-form error detail must be hashed as private data: {raw}"
    );
    assert!(
        !raw.contains("private-path") && !raw.contains("probe failed safely"),
        "error details must not leak as plain personal text: {raw}"
    );
    assert!(
        raw.lines()
            .filter(|line| line.contains("code=media.helper"))
            .all(|line| line.starts_with("t=") && line.contains("lvl=warn")),
        "each helper error is one warn event line: {raw}"
    );

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn controller_is_a_media_source_behind_one_interface() {
    let mut controller = MediaHelperController::new(StubDriver::playing());
    assert_eq!(controller.provider(), MediaProvider::MediaRemote);
    assert!(!controller.is_native());
    assert_eq!(controller.health(), SourceHealth::Healthy);

    controller
        .probe_or_start()
        .expect("probe_or_start accepted");
    assert_eq!(controller.driver().probes, 1);
    assert_eq!(controller.driver().starts, 1);

    controller.stop();
    assert_eq!(controller.driver().stops, 1);
    assert_eq!(
        controller.session().phase(),
        MediaSessionPhase::Stopped {
            reason: glance_core::media_session::MediaStopReason::Disabled
        }
    );
}

#[test]
fn machine_with_native_music_playing_emits_zero_probes_across_hover_cycles() {
    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
    use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
    use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};

    let display = DisplayGeometry {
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
    };
    let mut session = NotchSession::start(NotchConfig::default(), FakePlatform::new(vec![display]));
    let track = MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: MediaProvider::AppleMusic.bundle_id().map(str::to_string),
        source_label: MediaProvider::AppleMusic.display_name().to_string(),
        track_id: "apple-music-1".into(),
        title: "Track".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_secs: 200.0,
        position_secs: 10.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    };
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(track));
    assert!(session.machine().media().has_live_native_source());
    session.platform_mut().clear_commands();

    for _ in 0..10 {
        session.dispatch(PlatformEvent::PointerEnteredNotch);
        session.advance(Duration::from_millis(150));
        assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
        session.dispatch(PlatformEvent::PointerLeftNotch);
        session.advance(Duration::from_millis(400));
        assert_ne!(session.machine().phase(), NotchPhase::ExpandedNotch);
    }
    let probes = session
        .platform()
        .commands()
        .iter()
        .filter(|command| matches!(command, PlatformCommand::ProbeMediaNowPlaying))
        .count();
    assert_eq!(probes, 0, "native playing must suppress every hover probe");
}
