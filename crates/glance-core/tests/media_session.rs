//! Media session lifecycle: lazy helper start, probe, pause grace, idle stop, health
//! backoff and shutdown. The helper is a process with real memory, so every transition
//! here is about not holding it longer than the session needs.

use std::time::Duration;

use glance_core::media_session::{
    MEDIA_SESSION_BACKOFF_BASE, MEDIA_SESSION_IDLE_GRACE, MEDIA_SESSION_MAX_HEALTH_ATTEMPTS,
    MEDIA_SESSION_PAUSE_GRACE, MediaGraceKind, MediaSession, MediaSessionAction, MediaSessionEvent,
    MediaSessionPhase, MediaSessionPlayback, MediaStopReason,
};

fn list(effects: impl IntoIterator<Item = MediaSessionAction>) -> Vec<MediaSessionAction> {
    effects.into_iter().collect()
}

fn active_session() -> MediaSession {
    let mut session = MediaSession::new(true);
    assert_eq!(
        list(session.handle(MediaSessionEvent::AudioSustained)),
        vec![MediaSessionAction::StartHelper]
    );
    session.handle(MediaSessionEvent::HelperStarted);
    session
}

#[test]
fn idle_never_starts_the_helper_without_sustained_audio_or_a_probe() {
    let mut session = MediaSession::new(true);
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
    assert!(
        session
            .handle(MediaSessionEvent::AudioOutput { active: true })
            .is_empty()
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);

    let started = list(session.handle(MediaSessionEvent::AudioSustained));
    assert_eq!(started, vec![MediaSessionAction::StartHelper]);
    assert!(matches!(
        session.phase(),
        MediaSessionPhase::Active {
            playback: MediaSessionPlayback::Unknown
        }
    ));
}

#[test]
fn a_notch_probe_starts_on_a_found_track_and_returns_to_idle_on_a_miss() {
    let mut session = MediaSession::new(true);
    assert_eq!(
        list(session.handle(MediaSessionEvent::NotchProbe)),
        &[MediaSessionAction::ProbeNowPlaying]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Probing);

    assert_eq!(
        list(session.handle(MediaSessionEvent::ProbeFinished { found: true })),
        &[MediaSessionAction::StartHelper]
    );
    assert!(session.phase().is_active());

    let mut miss = MediaSession::new(true);
    miss.handle(MediaSessionEvent::NotchProbe);
    assert!(
        miss.handle(MediaSessionEvent::ProbeFinished { found: false })
            .is_empty()
    );
    assert_eq!(miss.phase(), MediaSessionPhase::Idle);
}

#[test]
fn a_loaded_track_gets_the_pause_grace_then_stops_without_clearing_metadata() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    assert!(matches!(
        session.phase(),
        MediaSessionPhase::Active {
            playback: MediaSessionPlayback::Playing
        }
    ));

    // A loaded track (playing or paused) gets the bounded pause grace, never an
    // unbounded helper lifetime.
    assert_eq!(
        list(session.handle(MediaSessionEvent::AudioOutput { active: false })),
        vec![MediaSessionAction::ArmGrace {
            kind: MediaGraceKind::Pause,
            delay: MEDIA_SESSION_PAUSE_GRACE,
        }]
    );
    assert_eq!(session.grace_kind(), Some(MediaGraceKind::Pause));
    assert_eq!(
        session.phase(),
        MediaSessionPhase::Grace {
            kind: MediaGraceKind::Pause
        }
    );

    assert_eq!(
        list(session.handle(MediaSessionEvent::GraceElapsed)),
        &[MediaSessionAction::StopHelper]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
    assert!(
        !session.track_loaded(),
        "the helper is gone; MediaState (not the session) retains metadata and cover"
    );
}

#[test]
fn no_track_idle_stops_after_the_short_idle_grace() {
    let mut session = active_session();
    assert!(!session.track_loaded());
    assert_eq!(
        list(session.handle(MediaSessionEvent::AudioOutput { active: false })),
        &[MediaSessionAction::ArmGrace {
            kind: MediaGraceKind::Idle,
            delay: MEDIA_SESSION_IDLE_GRACE,
        }]
    );
    assert_eq!(
        list(session.handle(MediaSessionEvent::GraceElapsed)),
        &[MediaSessionAction::StopHelper]
    );
}

#[test]
fn metadata_only_snapshots_never_stop_a_paused_session_early() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    session.handle(MediaSessionEvent::AudioOutput { active: false });
    assert_eq!(session.grace_kind(), Some(MediaGraceKind::Pause));

    // A metadata-only snapshot reasserts the loaded track but keeps the bounded grace.
    assert!(
        session
            .handle(MediaSessionEvent::Snapshot { playing: false })
            .is_empty()
    );
    assert_eq!(session.grace_kind(), Some(MediaGraceKind::Pause));
    assert!(session.track_loaded());

    // Audio returning cancels the grace without restarting a process.
    assert_eq!(
        list(session.handle(MediaSessionEvent::AudioOutput { active: true })),
        &[MediaSessionAction::CancelGrace]
    );
    assert!(session.phase().is_active());
}

#[test]
fn an_idle_grace_is_escalated_to_pause_grace_when_a_track_appears() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::AudioOutput { active: false });
    assert_eq!(session.grace_kind(), Some(MediaGraceKind::Idle));
    assert_eq!(
        list(session.handle(MediaSessionEvent::Snapshot { playing: false })),
        &[MediaSessionAction::ArmGrace {
            kind: MediaGraceKind::Pause,
            delay: MEDIA_SESSION_PAUSE_GRACE,
        }]
    );
}

#[test]
fn a_real_source_clear_ends_the_session_after_a_short_idle_grace() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    assert_eq!(
        list(session.handle(MediaSessionEvent::TrackCleared)),
        &[MediaSessionAction::ArmGrace {
            kind: MediaGraceKind::Idle,
            delay: MEDIA_SESSION_IDLE_GRACE,
        }]
    );
    assert!(!session.track_loaded());
    assert_eq!(
        list(session.handle(MediaSessionEvent::GraceElapsed)),
        &[MediaSessionAction::StopHelper]
    );
}

#[test]
fn health_failures_retry_with_exponential_backoff_then_fail_closed() {
    assert_eq!(MEDIA_SESSION_MAX_HEALTH_ATTEMPTS, 3);
    let mut session = MediaSession::new(true);
    session.handle(MediaSessionEvent::AudioSustained);

    assert_eq!(
        list(session.handle(MediaSessionEvent::HealthCheckFailed)),
        &[MediaSessionAction::ScheduleRetry {
            delay: MEDIA_SESSION_BACKOFF_BASE,
        }]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Backoff { attempt: 1 });
    assert_eq!(
        list(session.handle(MediaSessionEvent::RetryElapsed)),
        &[MediaSessionAction::StartHelper]
    );

    assert_eq!(
        list(session.handle(MediaSessionEvent::HealthCheckFailed)),
        &[MediaSessionAction::ScheduleRetry {
            delay: MEDIA_SESSION_BACKOFF_BASE * 2,
        }]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Backoff { attempt: 2 });
    session.handle(MediaSessionEvent::RetryElapsed);
    assert_eq!(
        list(session.handle(MediaSessionEvent::HealthCheckFailed)),
        &[MediaSessionAction::MarkUnavailable]
    );
    assert_eq!(
        session.phase(),
        MediaSessionPhase::Stopped {
            reason: MediaStopReason::Unavailable
        }
    );

    // Fail-closed: no further automatic retries on this macOS version.
    assert!(session.handle(MediaSessionEvent::AudioSustained).is_empty());
    assert!(session.handle(MediaSessionEvent::NotchProbe).is_empty());
}

#[test]
fn a_first_snapshot_resets_health_backoff_so_a_long_session_gets_a_fresh_budget() {
    let mut session = MediaSession::new(true);
    session.handle(MediaSessionEvent::AudioSustained);
    session.handle(MediaSessionEvent::HealthCheckFailed);
    assert_eq!(session.health_attempts(), 1);
    session.handle(MediaSessionEvent::RetryElapsed);
    session.handle(MediaSessionEvent::HelperStarted);
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    assert_eq!(session.health_attempts(), 0);
}

#[test]
fn unexpected_helper_exit_restarts_with_backoff_but_shutdown_does_not() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    assert_eq!(
        list(session.handle(MediaSessionEvent::HelperExited)),
        &[MediaSessionAction::ScheduleRetry {
            delay: MEDIA_SESSION_BACKOFF_BASE,
        }]
    );
    assert!(matches!(session.phase(), MediaSessionPhase::Backoff { .. }));

    assert_eq!(
        list(session.handle(MediaSessionEvent::Shutdown)),
        &[MediaSessionAction::StopHelper]
    );
    assert_eq!(
        session.phase(),
        MediaSessionPhase::Stopped {
            reason: MediaStopReason::Shutdown
        }
    );
    assert!(
        session.handle(MediaSessionEvent::Shutdown).is_empty(),
        "shutdown must be idempotent"
    );
    assert!(session.handle(MediaSessionEvent::AudioSustained).is_empty());
}

#[test]
fn disabled_rejects_probes_and_re_enabling_returns_to_idle() {
    let mut session = active_session();
    assert_eq!(
        list(session.handle(MediaSessionEvent::Disabled)),
        &[MediaSessionAction::StopHelper]
    );
    assert_eq!(
        session.phase(),
        MediaSessionPhase::Stopped {
            reason: MediaStopReason::Disabled
        }
    );
    assert!(session.handle(MediaSessionEvent::NotchProbe).is_empty());

    session.handle(MediaSessionEvent::Enabled);
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
    assert_eq!(
        list(session.handle(MediaSessionEvent::NotchProbe)),
        &[MediaSessionAction::ProbeNowPlaying]
    );
}

#[test]
fn probes_are_ignored_while_active_probing_or_backing_off() {
    let mut active = active_session();
    assert!(active.handle(MediaSessionEvent::NotchProbe).is_empty());
    assert!(active.phase().is_active());

    let mut probing = MediaSession::new(true);
    probing.handle(MediaSessionEvent::NotchProbe);
    assert!(probing.handle(MediaSessionEvent::NotchProbe).is_empty());

    let mut backoff = MediaSession::new(true);
    backoff.handle(MediaSessionEvent::AudioSustained);
    backoff.handle(MediaSessionEvent::HealthCheckFailed);
    assert!(backoff.handle(MediaSessionEvent::NotchProbe).is_empty());
    assert!(matches!(backoff.phase(), MediaSessionPhase::Backoff { .. }));
}

#[test]
fn a_stale_grace_firing_cannot_stop_a_resumed_session() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    session.handle(MediaSessionEvent::AudioOutput { active: false });
    session.handle(MediaSessionEvent::AudioOutput { active: true });
    assert!(
        session.handle(MediaSessionEvent::GraceElapsed).is_empty(),
        "a fenced timer that fired after resume must not stop the helper"
    );
    assert!(session.phase().is_active());
}

#[test]
fn callers_can_inspect_the_production_grace_constants() {
    assert_eq!(MEDIA_SESSION_PAUSE_GRACE, Duration::from_secs(30));
    assert_eq!(MEDIA_SESSION_IDLE_GRACE, Duration::from_secs(8));
    assert_eq!(MEDIA_SESSION_BACKOFF_BASE, Duration::from_secs(1));
}

#[test]
fn arbitrary_audio_without_a_track_stops_after_the_confirmation_window() {
    let mut session = active_session();
    assert!(!session.track_loaded());
    assert_eq!(
        list(session.handle(MediaSessionEvent::NoTrackTimeout)),
        vec![MediaSessionAction::StopHelper]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);

    // Once a real track is loaded the confirmation timeout can never stop it early.
    let mut loaded = active_session();
    loaded.handle(MediaSessionEvent::Snapshot { playing: true });
    assert!(loaded.handle(MediaSessionEvent::NoTrackTimeout).is_empty());
    assert!(loaded.phase().is_active());
}

// REG-119: see docs/regressions.md
#[test]
fn pause_grace_expiry_clears_the_loaded_track_for_the_next_audio_helper() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: false });
    session.handle(MediaSessionEvent::AudioOutput { active: false });
    assert_eq!(session.grace_kind(), Some(MediaGraceKind::Pause));
    assert!(session.track_loaded());

    assert_eq!(
        list(session.handle(MediaSessionEvent::GraceElapsed)),
        &[MediaSessionAction::StopHelper]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
    assert!(
        !session.track_loaded(),
        "grace expiry must not leave a loaded track that suppresses confirmation"
    );

    // The next helper starts from arbitrary audio, not from the previous track.
    assert_eq!(
        list(session.handle(MediaSessionEvent::AudioSustained)),
        &[MediaSessionAction::StartHelper]
    );
    assert!(session.phase().is_active());
    assert!(!session.track_loaded());
    assert_eq!(
        list(session.handle(MediaSessionEvent::NoTrackTimeout)),
        &[MediaSessionAction::StopHelper]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
}

// REG-119: see docs/regressions.md
#[test]
fn a_crashed_paused_helper_cannot_leave_a_retry_helper_running_without_a_track() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: false });
    assert!(session.track_loaded());

    assert_eq!(
        list(session.handle(MediaSessionEvent::HelperExited)),
        &[MediaSessionAction::ScheduleRetry {
            delay: MEDIA_SESSION_BACKOFF_BASE,
        }]
    );
    assert!(
        !session.track_loaded(),
        "a crashed helper cannot loan its loaded flag to the retry process"
    );

    assert_eq!(
        list(session.handle(MediaSessionEvent::RetryElapsed)),
        &[MediaSessionAction::StartHelper]
    );
    assert!(session.phase().is_active());
    assert!(!session.track_loaded());
    assert_eq!(
        list(session.handle(MediaSessionEvent::NoTrackTimeout)),
        &[MediaSessionAction::StopHelper]
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
}

// REG-119: see docs/regressions.md
#[test]
fn a_probe_miss_clears_any_stale_loaded_state() {
    let mut session = active_session();
    session.handle(MediaSessionEvent::Snapshot { playing: true });
    session.handle(MediaSessionEvent::AudioOutput { active: false });
    session.handle(MediaSessionEvent::GraceElapsed);
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
    assert!(!session.track_loaded());

    session.handle(MediaSessionEvent::NotchProbe);
    assert_eq!(session.phase(), MediaSessionPhase::Probing);
    assert!(!session.track_loaded());
    assert!(
        session
            .handle(MediaSessionEvent::ProbeFinished { found: false })
            .is_empty()
    );
    assert_eq!(session.phase(), MediaSessionPhase::Idle);
    assert!(!session.track_loaded());
}
