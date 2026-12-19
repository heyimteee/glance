//! Pure media-session lifecycle that owns the lazy MediaRemote helper.
//!
//! `idle → probing → active(playing|paused) → grace → stopped` is deliberately pure and
//! time-agnostic: actions ask the platform to start/stop the helper, arm a bounded grace,
//! or schedule a health retry. The macOS supervisor owns the process and its watchdog;
//! this state machine owns the policy and is fully testable without a browser or audio.

use std::collections::VecDeque;
use std::time::Duration;

use crate::effect::Effects;
use crate::media::{MediaProvider, SourceHealth};

/// How long a loaded track (including a paused one) keeps the helper alive after audio stops.
pub const MEDIA_SESSION_PAUSE_GRACE: Duration = Duration::from_secs(30);
/// How long the helper waits with no loaded track before stopping.
pub const MEDIA_SESSION_IDLE_GRACE: Duration = Duration::from_secs(8);
/// Base delay for the first health/backoff retry.
pub const MEDIA_SESSION_BACKOFF_BASE: Duration = Duration::from_secs(1);
/// Number of failed health checks before media is marked unavailable for this macOS version.
pub const MEDIA_SESSION_MAX_HEALTH_ATTEMPTS: u32 = 3;

/// Why the helper is being kept alive during a grace window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaGraceKind {
    /// A track is loaded (usually paused); keep identity/artwork for a while.
    Pause,
    /// No track is loaded; stop soon after audio disappears.
    Idle,
}

impl MediaGraceKind {
    pub const fn delay(self) -> Duration {
        match self {
            Self::Pause => MEDIA_SESSION_PAUSE_GRACE,
            Self::Idle => MEDIA_SESSION_IDLE_GRACE,
        }
    }
}

/// Playback phase inside an active helper session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaSessionPlayback {
    #[default]
    Unknown,
    Playing,
    Paused,
}

/// Terminal reason a session stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaStopReason {
    Disabled,
    Unavailable,
    Shutdown,
}

/// The currently visible lifecycle phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSessionPhase {
    Idle,
    Probing,
    Active { playback: MediaSessionPlayback },
    Grace { kind: MediaGraceKind },
    Backoff { attempt: u32 },
    Stopped { reason: MediaStopReason },
}

impl MediaSessionPhase {
    /// True while a helper process may be running (`active` or `grace`).
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active { .. } | Self::Grace { .. })
    }

    pub const fn is_playing(self) -> bool {
        matches!(
            self,
            Self::Active {
                playback: MediaSessionPlayback::Playing
            }
        )
    }
}

/// The unified seam for a media provider: native applications, the system-wide helper,
/// or a future source behind the same interface (#134).
pub trait MediaSource {
    /// Which [`MediaProvider`] this source reports as.
    fn provider(&self) -> MediaProvider;
    /// True for a native player (Apple Music / Spotify), false for the helper source.
    fn is_native(&self) -> bool;
    /// Current liveness/health of the source.
    fn health(&self) -> SourceHealth;
    /// Event-driven probe or start request. Sources may suppress this while covered.
    fn probe_or_start(&mut self) -> Result<(), String>;
    /// Stops the source's helper/stream cleanly.
    fn stop(&mut self);
}

/// The process boundary of the lazy media helper, injectable so policy tests never
/// spawn `/usr/bin/perl`.
pub trait HelperDriver {
    /// Runs one bounded now-playing probe. `Ok(true)` means a live track was found.
    fn probe(&mut self) -> Result<bool, String>;
    /// Starts the streaming helper process.
    fn start(&mut self) -> Result<(), String>;
    /// Stops the streaming helper process; must be idempotent.
    fn stop(&mut self);
    /// Current driver health (defaults to healthy for simple stubs).
    fn health(&self) -> SourceHealth {
        SourceHealth::Healthy
    }
}

/// Inputs from CoreAudio, the adapter stream, a notch probe, or teardown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSessionEvent {
    Enabled,
    Disabled,
    /// CoreAudio aggregate output state; sustained output is reported separately.
    AudioOutput {
        active: bool,
    },
    /// Non-system output remained active through the debounce window.
    AudioSustained,
    /// The notch opened/woke and should probe now-playing even if audio was missed.
    NotchProbe,
    /// Explicit wake/dead-app recovery probe that bypasses the idle-window latch.
    ForceProbe,
    /// A native provider (Apple Music or Spotify) currently covers playback.
    NativeSourceCovering(bool),
    ProbeFinished {
        found: bool,
    },
    /// A real snapshot arrived; `playing` is its playback state.
    Snapshot {
        playing: bool,
    },
    /// The provider reports no current track (a real source clear, not a helper stop).
    TrackCleared,
    HelperStarted,
    /// Adapter health check failed before a helper session could start.
    HealthCheckFailed,
    /// The adapter stream ended unexpectedly after a helper session started.
    HelperExited,
    GraceElapsed,
    RetryElapsed,
    /// A helper started from audio never saw a now-playing track before its confirmation
    /// window; arbitrary non-system audio must not hold the process.
    NoTrackTimeout,
    Shutdown,
}

/// Actions the platform supervisor must perform for one transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSessionAction {
    StartHelper,
    ProbeNowPlaying,
    StopHelper,
    ArmGrace {
        kind: MediaGraceKind,
        delay: Duration,
    },
    CancelGrace,
    ScheduleRetry {
        delay: Duration,
    },
    MarkUnavailable,
}

/// Pure helper-lifecycle policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSession {
    phase: MediaSessionPhase,
    playback: MediaSessionPlayback,
    track_loaded: bool,
    audio_active: bool,
    audio_known: bool,
    health_attempts: u32,
    max_health_attempts: u32,
    native_covering: bool,
    probe_consumed_in_idle_window: bool,
}

impl MediaSession {
    pub fn new(enabled: bool) -> Self {
        Self {
            phase: if enabled {
                MediaSessionPhase::Idle
            } else {
                MediaSessionPhase::Stopped {
                    reason: MediaStopReason::Disabled,
                }
            },
            playback: MediaSessionPlayback::Unknown,
            track_loaded: false,
            audio_active: false,
            audio_known: false,
            health_attempts: 0,
            max_health_attempts: MEDIA_SESSION_MAX_HEALTH_ATTEMPTS,
            native_covering: false,
            probe_consumed_in_idle_window: false,
        }
    }

    /// Constructor with a caller-owned retry budget (used by the macOS supervisor's timings).
    pub fn with_max_health_attempts(enabled: bool, max_attempts: u32) -> Self {
        let mut session = Self::new(enabled);
        session.max_health_attempts = max_attempts.max(1);
        session
    }

    pub const fn phase(&self) -> MediaSessionPhase {
        self.phase
    }

    pub fn is_active(&self) -> bool {
        self.phase.is_active()
    }

    pub const fn track_loaded(&self) -> bool {
        self.track_loaded
    }

    pub const fn audio_active(&self) -> bool {
        self.audio_active
    }

    pub const fn playback(&self) -> MediaSessionPlayback {
        self.playback
    }

    pub const fn health_attempts(&self) -> u32 {
        self.health_attempts
    }

    pub const fn grace_kind(&self) -> Option<MediaGraceKind> {
        match self.phase {
            MediaSessionPhase::Grace { kind } => Some(kind),
            _ => None,
        }
    }

    pub const fn stop_reason(&self) -> Option<MediaStopReason> {
        match self.phase {
            MediaSessionPhase::Stopped { reason } => Some(reason),
            _ => None,
        }
    }

    pub const fn native_covering(&self) -> bool {
        self.native_covering
    }

    pub const fn probe_consumed_in_idle_window(&self) -> bool {
        self.probe_consumed_in_idle_window
    }

    pub fn handle(&mut self, event: MediaSessionEvent) -> Effects<MediaSessionAction> {
        match event {
            MediaSessionEvent::Enabled => self.on_enabled(),
            MediaSessionEvent::Disabled => self.on_stopped(MediaStopReason::Disabled),
            MediaSessionEvent::Shutdown => self.on_stopped(MediaStopReason::Shutdown),
            MediaSessionEvent::AudioOutput { active } => {
                let was_active = self.audio_active;
                self.audio_active = active;
                self.audio_known = true;
                if active != was_active {
                    self.probe_consumed_in_idle_window = false;
                }
                self.on_audio_changed(active)
            }
            MediaSessionEvent::AudioSustained => self.on_audio_sustained(),
            MediaSessionEvent::NotchProbe => self.on_notch_probe(),
            MediaSessionEvent::ForceProbe => self.on_force_probe(),
            MediaSessionEvent::NativeSourceCovering(covering) => {
                self.on_native_source_covering(covering)
            }
            MediaSessionEvent::ProbeFinished { found } => self.on_probe_finished(found),
            MediaSessionEvent::Snapshot { playing } => self.on_snapshot(playing),
            MediaSessionEvent::TrackCleared => self.on_track_cleared(),
            MediaSessionEvent::HelperStarted => self.on_helper_started(),
            MediaSessionEvent::HealthCheckFailed => self.on_failure(),
            MediaSessionEvent::HelperExited => self.on_helper_exited(),
            MediaSessionEvent::GraceElapsed => self.on_grace_elapsed(),
            MediaSessionEvent::RetryElapsed => self.on_retry_elapsed(),
            MediaSessionEvent::NoTrackTimeout => self.on_no_track_timeout(),
        }
    }

    fn on_enabled(&mut self) -> Effects<MediaSessionAction> {
        self.probe_consumed_in_idle_window = false;
        if matches!(self.phase, MediaSessionPhase::Stopped { .. }) {
            self.phase = MediaSessionPhase::Idle;
            self.playback = MediaSessionPlayback::Unknown;
            self.track_loaded = false;
            self.audio_active = false;
            self.audio_known = false;
            self.health_attempts = 0;
        }
        Effects::none()
    }

    fn on_stopped(&mut self, reason: MediaStopReason) -> Effects<MediaSessionAction> {
        if matches!(self.phase, MediaSessionPhase::Stopped { .. }) {
            return Effects::none();
        }
        let needs_stop = !matches!(
            self.phase,
            MediaSessionPhase::Idle | MediaSessionPhase::Stopped { .. }
        );
        self.phase = MediaSessionPhase::Stopped { reason };
        self.playback = MediaSessionPlayback::Unknown;
        self.track_loaded = false;
        self.audio_active = false;
        self.audio_known = false;
        self.health_attempts = 0;
        if needs_stop {
            Effects::one(MediaSessionAction::StopHelper)
        } else {
            Effects::none()
        }
    }

    fn on_audio_changed(&mut self, active: bool) -> Effects<MediaSessionAction> {
        if active && self.native_covering {
            return Effects::none();
        }
        match self.phase {
            MediaSessionPhase::Active { .. } if !active => self.arm_grace(if self.track_loaded {
                MediaGraceKind::Pause
            } else {
                MediaGraceKind::Idle
            }),
            MediaSessionPhase::Grace { kind } => {
                if active {
                    self.phase = MediaSessionPhase::Active {
                        playback: self.playback,
                    };
                    return Effects::one(MediaSessionAction::CancelGrace);
                }
                let desired = if self.track_loaded {
                    MediaGraceKind::Pause
                } else {
                    MediaGraceKind::Idle
                };
                if desired != kind {
                    self.arm_grace(desired)
                } else {
                    Effects::none()
                }
            }
            _ => Effects::none(),
        }
    }

    fn on_audio_sustained(&mut self) -> Effects<MediaSessionAction> {
        if self.native_covering {
            return Effects::none();
        }
        match self.phase {
            MediaSessionPhase::Idle => {
                self.phase = MediaSessionPhase::Active {
                    playback: MediaSessionPlayback::Unknown,
                };
                self.playback = MediaSessionPlayback::Unknown;
                self.track_loaded = false;
                Effects::one(MediaSessionAction::StartHelper)
            }
            MediaSessionPhase::Grace { .. } => {
                self.phase = MediaSessionPhase::Active {
                    playback: self.playback,
                };
                Effects::one(MediaSessionAction::CancelGrace)
            }
            _ => Effects::none(),
        }
    }

    fn on_notch_probe(&mut self) -> Effects<MediaSessionAction> {
        if self.native_covering {
            return Effects::none();
        }
        if self.phase == MediaSessionPhase::Idle && !self.probe_consumed_in_idle_window {
            self.track_loaded = false;
            self.probe_consumed_in_idle_window = true;
            self.phase = MediaSessionPhase::Probing;
            Effects::one(MediaSessionAction::ProbeNowPlaying)
        } else {
            Effects::none()
        }
    }

    fn on_force_probe(&mut self) -> Effects<MediaSessionAction> {
        match self.phase {
            MediaSessionPhase::Stopped { .. }
            | MediaSessionPhase::Probing
            | MediaSessionPhase::Backoff { .. } => Effects::none(),
            MediaSessionPhase::Idle => {
                self.track_loaded = false;
                self.probe_consumed_in_idle_window = true;
                self.phase = MediaSessionPhase::Probing;
                Effects::one(MediaSessionAction::ProbeNowPlaying)
            }
            MediaSessionPhase::Active { .. } | MediaSessionPhase::Grace { .. } => {
                self.probe_consumed_in_idle_window = true;
                Effects::one(MediaSessionAction::ProbeNowPlaying)
            }
        }
    }

    fn on_native_source_covering(&mut self, covering: bool) -> Effects<MediaSessionAction> {
        self.native_covering = covering;
        if !covering {
            self.probe_consumed_in_idle_window = false;
            return Effects::none();
        }
        match self.phase {
            MediaSessionPhase::Probing => {
                self.phase = MediaSessionPhase::Idle;
                self.track_loaded = false;
                self.playback = MediaSessionPlayback::Unknown;
                Effects::none()
            }
            MediaSessionPhase::Active { .. } if !self.track_loaded => {
                self.arm_grace(MediaGraceKind::Idle)
            }
            MediaSessionPhase::Grace { kind }
                if !self.track_loaded && kind != MediaGraceKind::Idle =>
            {
                self.arm_grace(MediaGraceKind::Idle)
            }
            _ => Effects::none(),
        }
    }

    fn on_probe_finished(&mut self, found: bool) -> Effects<MediaSessionAction> {
        if self.phase != MediaSessionPhase::Probing {
            return Effects::none();
        }
        if found {
            if self.native_covering {
                // A native source began covering while the probe was in flight: remember
                // nothing and do not start the helper beneath it.
                self.track_loaded = false;
                self.playback = MediaSessionPlayback::Unknown;
                self.phase = MediaSessionPhase::Idle;
                return Effects::none();
            }
            self.phase = MediaSessionPhase::Active {
                playback: MediaSessionPlayback::Unknown,
            };
            self.playback = MediaSessionPlayback::Unknown;
            Effects::one(MediaSessionAction::StartHelper)
        } else {
            // A missed probe must not leave a previous track's loaded flag behind: an
            // audio-started helper would then skip its no-track confirmation stop.
            self.track_loaded = false;
            self.phase = MediaSessionPhase::Idle;
            Effects::none()
        }
    }

    fn on_snapshot(&mut self, playing: bool) -> Effects<MediaSessionAction> {
        if matches!(self.phase, MediaSessionPhase::Stopped { .. }) {
            return Effects::none();
        }
        self.track_loaded = true;
        self.health_attempts = 0;
        self.playback = if playing {
            MediaSessionPlayback::Playing
        } else {
            MediaSessionPlayback::Paused
        };
        match self.phase {
            MediaSessionPhase::Active { .. } => {
                self.phase = MediaSessionPhase::Active {
                    playback: self.playback,
                };
                if self.audio_known && !self.audio_active && self.track_loaded {
                    self.arm_grace(MediaGraceKind::Pause)
                } else {
                    Effects::none()
                }
            }
            MediaSessionPhase::Grace {
                kind: MediaGraceKind::Idle,
            } => self.arm_grace(MediaGraceKind::Pause),
            MediaSessionPhase::Grace {
                kind: MediaGraceKind::Pause,
            } => Effects::none(),
            _ => Effects::none(),
        }
    }

    fn on_track_cleared(&mut self) -> Effects<MediaSessionAction> {
        self.track_loaded = false;
        self.playback = MediaSessionPlayback::Unknown;
        match self.phase {
            MediaSessionPhase::Active { .. } | MediaSessionPhase::Grace { .. } => {
                self.arm_grace(MediaGraceKind::Idle)
            }
            _ => Effects::none(),
        }
    }

    fn on_helper_started(&mut self) -> Effects<MediaSessionAction> {
        if let MediaSessionPhase::Active { .. } = self.phase {
            self.phase = MediaSessionPhase::Active {
                playback: self.playback,
            };
        }
        Effects::none()
    }

    fn on_failure(&mut self) -> Effects<MediaSessionAction> {
        match self.phase {
            MediaSessionPhase::Active { .. }
            | MediaSessionPhase::Grace { .. }
            | MediaSessionPhase::Backoff { .. } => {
                self.track_loaded = false;
                self.playback = MediaSessionPlayback::Unknown;
                self.retry_or_fail()
            }
            MediaSessionPhase::Probing => {
                self.track_loaded = false;
                self.phase = MediaSessionPhase::Idle;
                Effects::none()
            }
            MediaSessionPhase::Idle | MediaSessionPhase::Stopped { .. } => Effects::none(),
        }
    }

    fn on_helper_exited(&mut self) -> Effects<MediaSessionAction> {
        match self.phase {
            MediaSessionPhase::Active { .. } | MediaSessionPhase::Grace { .. } => {
                // The process that owned the loaded track is gone. A retry helper starts
                // with no track until its own stream delivers one, so the confirmation
                // window must apply again.
                self.track_loaded = false;
                self.playback = MediaSessionPlayback::Unknown;
                self.retry_or_fail()
            }
            MediaSessionPhase::Probing => {
                self.track_loaded = false;
                self.phase = MediaSessionPhase::Idle;
                Effects::none()
            }
            _ => Effects::none(),
        }
    }

    fn on_grace_elapsed(&mut self) -> Effects<MediaSessionAction> {
        if matches!(self.phase, MediaSessionPhase::Grace { .. }) {
            self.phase = MediaSessionPhase::Idle;
            self.playback = MediaSessionPlayback::Unknown;
            // A real return to Idle from grace resets the one-probe-per-window latch.
            self.probe_consumed_in_idle_window = false;
            // The helper is stopped; metadata/artwork retention lives in MediaState. A
            // later audio-started helper must prove it has a track before it is held.
            self.track_loaded = false;
            Effects::one(MediaSessionAction::StopHelper)
        } else {
            Effects::none()
        }
    }

    fn on_no_track_timeout(&mut self) -> Effects<MediaSessionAction> {
        if matches!(self.phase, MediaSessionPhase::Active { .. }) && !self.track_loaded {
            self.phase = MediaSessionPhase::Idle;
            self.playback = MediaSessionPlayback::Unknown;
            self.probe_consumed_in_idle_window = false;
            Effects::one(MediaSessionAction::StopHelper)
        } else {
            Effects::none()
        }
    }

    fn on_retry_elapsed(&mut self) -> Effects<MediaSessionAction> {
        if matches!(self.phase, MediaSessionPhase::Backoff { .. }) {
            self.phase = MediaSessionPhase::Active {
                playback: MediaSessionPlayback::Unknown,
            };
            self.playback = MediaSessionPlayback::Unknown;
            self.track_loaded = false;
            Effects::one(MediaSessionAction::StartHelper)
        } else {
            Effects::none()
        }
    }

    fn retry_or_fail(&mut self) -> Effects<MediaSessionAction> {
        self.health_attempts = self.health_attempts.saturating_add(1);
        if self.health_attempts >= self.max_health_attempts {
            self.phase = MediaSessionPhase::Stopped {
                reason: MediaStopReason::Unavailable,
            };
            self.playback = MediaSessionPlayback::Unknown;
            self.track_loaded = false;
            self.audio_active = false;
            self.audio_known = false;
            return Effects::one(MediaSessionAction::MarkUnavailable);
        }
        let delay = MEDIA_SESSION_BACKOFF_BASE
            .saturating_mul(1 << (self.health_attempts.saturating_sub(1)));
        self.phase = MediaSessionPhase::Backoff {
            attempt: self.health_attempts,
        };
        Effects::one(MediaSessionAction::ScheduleRetry { delay })
    }

    fn arm_grace(&mut self, kind: MediaGraceKind) -> Effects<MediaSessionAction> {
        self.phase = MediaSessionPhase::Grace { kind };
        Effects::one(MediaSessionAction::ArmGrace {
            kind,
            delay: kind.delay(),
        })
    }
}

fn log_helper_error(stage: &'static str, kind: &'static str, detail: &str) {
    crate::diag::event(crate::diag::Level::Warn, "media.helper")
        .field("stage", stage)
        .field("kind", kind)
        .private("detail", detail)
        .emit();
}

/// Event-driven controller connecting the pure [`MediaSession`] policy to a
/// [`HelperDriver`]. Tests inject a stub driver to count probes/starts/stops without
/// spawning `/usr/bin/perl`; the macOS adapter can implement the same boundary.
pub struct MediaHelperController<D: HelperDriver> {
    session: MediaSession,
    driver: D,
    provider: MediaProvider,
    health: SourceHealth,
}

impl<D: HelperDriver> MediaHelperController<D> {
    pub fn new(driver: D) -> Self {
        Self::with_enabled(true, driver)
    }

    pub fn with_enabled(enabled: bool, driver: D) -> Self {
        let health = driver.health();
        Self {
            session: MediaSession::new(enabled),
            driver,
            provider: MediaProvider::MediaRemote,
            health,
        }
    }

    pub const fn session(&self) -> &MediaSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut MediaSession {
        &mut self.session
    }

    pub const fn driver(&self) -> &D {
        &self.driver
    }

    pub fn driver_mut(&mut self) -> &mut D {
        &mut self.driver
    }

    /// Applies one session event, executing the emitted helper actions through the
    /// driver and feeding the resulting completion events back into the session.
    /// Timer effects (`ArmGrace`, `CancelGrace`, `ScheduleRetry`) remain caller-owned.
    pub fn handle(&mut self, event: MediaSessionEvent) -> Vec<MediaSessionAction> {
        let mut executed = Vec::new();
        let mut pending_events: VecDeque<MediaSessionEvent> = VecDeque::new();
        let mut pending_actions: VecDeque<MediaSessionAction> = VecDeque::new();
        pending_actions.extend(self.session.handle(event));

        loop {
            while let Some(action) = pending_actions.pop_front() {
                executed.push(action);
                match action {
                    MediaSessionAction::StartHelper => match self.driver.start() {
                        Ok(()) => {
                            self.health = self.driver.health();
                            pending_events.push_back(MediaSessionEvent::HelperStarted);
                        }
                        Err(reason) => {
                            log_helper_error("start", "start_failed", &reason);
                            self.health = SourceHealth::Ended;
                            pending_events.push_back(MediaSessionEvent::HelperExited);
                        }
                    },
                    MediaSessionAction::ProbeNowPlaying => match self.driver.probe() {
                        Ok(found) => {
                            self.health = self.driver.health();
                            pending_events.push_back(MediaSessionEvent::ProbeFinished { found });
                        }
                        Err(reason) => {
                            log_helper_error("probe", "probe_failed", &reason);
                            self.health = SourceHealth::Ended;
                            pending_events
                                .push_back(MediaSessionEvent::ProbeFinished { found: false });
                        }
                    },
                    MediaSessionAction::StopHelper => {
                        self.driver.stop();
                        self.health = self.driver.health();
                    }
                    MediaSessionAction::MarkUnavailable => {
                        self.health = SourceHealth::Ended;
                    }
                    MediaSessionAction::ArmGrace { .. }
                    | MediaSessionAction::CancelGrace
                    | MediaSessionAction::ScheduleRetry { .. } => {}
                }
            }
            let Some(next) = pending_events.pop_front() else {
                break;
            };
            pending_actions.extend(self.session.handle(next));
        }
        executed
    }
}

impl<D: HelperDriver> MediaSource for MediaHelperController<D> {
    fn provider(&self) -> MediaProvider {
        self.provider
    }

    fn is_native(&self) -> bool {
        false
    }

    fn health(&self) -> SourceHealth {
        self.health
    }

    fn probe_or_start(&mut self) -> Result<(), String> {
        if matches!(self.session.phase(), MediaSessionPhase::Stopped { .. }) {
            return Err("media helper is stopped".to_string());
        }
        self.handle(MediaSessionEvent::NotchProbe);
        Ok(())
    }

    fn stop(&mut self) {
        self.handle(MediaSessionEvent::Disabled);
        self.health = SourceHealth::Ended;
    }
}
