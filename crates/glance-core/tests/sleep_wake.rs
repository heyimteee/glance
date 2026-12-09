//! Model tests for the system sleep/wake lifecycle (#118).
//!
//! Verifies:
//! - `resync(ResyncReason::Wake)` emits calendar refresh, media probe, and display reconciliation;
//! - overdue deadlines (hover collapse, deep dormant, GPU release, preview, transient battery
//!   alerts, media pause grace, calendar midnight rollover) are all reconciled so zero overdue
//!   deadlines survive wake;
//! - structured `power.will_sleep` and `power.wake_resync` diagnostic log lines are emitted;
//! - duplicate back-to-back wake notifications are deduplicated;
//! - overnight midnight and week boundaries across sleep refresh the calendar day cleanly;
//! - `SystemWillSleep` followed by `SystemDidWake` keeps retained surface state consistent with
//!   the resulting phase.

use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use glance_core::battery::BatterySnapshot;
use glance_core::calendar::{
    CalendarAuthStatus, CalendarDayBounds, CalendarWeekRequest, CalendarWeekSnapshot,
    SECONDS_PER_DAY,
};
use glance_core::diag::{self, Config};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, ResyncReason};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};

static DIAG_LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

fn ensure_diag_started() -> &'static PathBuf {
    DIAG_LOG_PATH.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("glance-core-sleep-wake-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let path = dir.join("Glance.log");
        assert!(diag::start(Config::new(&path)));
        path
    })
}

fn macbook_display() -> DisplayGeometry {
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

fn sample_week(week_start: i64, week_offset: i32, now_epoch_secs: i64) -> CalendarWeekSnapshot {
    let labels = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let bounds: Vec<CalendarDayBounds> = (0..7)
        .map(|i| {
            let start = week_start + i * SECONDS_PER_DAY;
            CalendarDayBounds {
                start_epoch_secs: start,
                end_epoch_secs: start + SECONDS_PER_DAY,
                utc_offset_secs: 0,
                weekday_label: labels[i as usize].into(),
                date_label: format!("{}", 1 + i),
            }
        })
        .collect();
    let day_offset = (now_epoch_secs - week_start).div_euclid(SECONDS_PER_DAY);
    let next_midnight = week_start + (day_offset + 1) * SECONDS_PER_DAY;
    CalendarWeekSnapshot::new(
        week_offset,
        next_midnight,
        bounds,
        Vec::new(),
        now_epoch_secs,
    )
}

fn sample_track(state: PlaybackState) -> MediaTrack {
    let provider = MediaProvider::Spotify;
    MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: "track-1".into(),
        title: "Night Drive".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_secs: 210.0,
        position_secs: 42.0,
        position_timestamp_secs: 100.0,
        position_known: true,
        playback_state: state,
        playback_rate: if state == PlaybackState::Playing {
            1.0
        } else {
            0.0
        },
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

fn authorized_calendar_session() -> NotchSession<FakePlatform> {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SetCalendarEnabled(true));
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    session.dispatch(PlatformEvent::EscapePressed);
    session.platform_mut().clear_commands();
    session
}

fn assert_surface_consistent(session: &NotchSession<FakePlatform>) {
    let machine = session.machine();
    let platform = session.platform();
    assert!(
        !machine.has_prewarmed_surface(),
        "no unconsumed prewarmed surface should remain after sleep/wake"
    );
    match machine.phase() {
        NotchPhase::DeepDormant => {
            assert!(!platform.overlay_visible(), "DeepDormant must be hidden");
            assert!(platform.gpu_parked(), "DeepDormant must park GPU");
            assert!(!platform.surface_warm(), "DeepDormant has no warm surface");
            assert!(machine.is_gpu_released(), "DeepDormant marks GPU released");
        }
        NotchPhase::WarmDormant => {
            assert!(!platform.overlay_visible(), "WarmDormant must be hidden");
            if machine.is_gpu_released() {
                assert!(
                    platform.gpu_parked() && !platform.surface_warm(),
                    "released WarmDormant must not claim a warm surface"
                );
            } else {
                assert!(
                    !platform.gpu_parked() && platform.surface_warm(),
                    "retained WarmDormant must keep a warm surface"
                );
            }
        }
        NotchPhase::CompactPill | NotchPhase::ExpandedNotch => {
            assert!(
                platform.overlay_visible(),
                "visible phase must show overlay"
            );
            assert!(!platform.gpu_parked(), "visible phase must not park GPU");
            assert!(platform.surface_warm(), "visible phase must have a surface");
            assert!(
                !machine.is_gpu_released(),
                "visible phase must not mark GPU released"
            );
        }
    }
}

// REG-T118-1: see docs/regressions.md
#[test]
fn resync_wake_emits_calendar_refresh_media_probe_and_display_reconciliation() {
    let mut session = authorized_calendar_session();
    // Arm pending calendar midnight rollover + deep dormant + GPU release timers.
    let monday = 1_763_942_400; // 2025-11-24 00:00:00 UTC
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_week(monday, 0, monday + 3_600),
        now_epoch_secs: monday + 3_600,
    });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::CalendarMidnightRollover)
            .is_some()
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some()
    );
    session.platform_mut().clear_commands();

    session.resync(ResyncReason::Wake);

    let commands = session.platform().commands();
    assert!(
        commands.contains(&PlatformCommand::RefreshCalendar {
            week: CalendarWeekRequest::Today
        }),
        "resync(Wake) must emit RefreshCalendar(Today): {commands:?}"
    );
    assert!(
        commands.contains(&PlatformCommand::ProbeMediaNowPlaying),
        "resync(Wake) must emit ProbeMediaNowPlaying: {commands:?}"
    );
    assert!(
        commands.contains(&PlatformCommand::ReconcileDisplays),
        "resync(Wake) must emit ReconcileDisplays: {commands:?}"
    );
    assert!(
        commands.contains(&PlatformCommand::SetOverlayDisplay {
            display_id: Some(42)
        }),
        "resync(Wake) must re-pin SetOverlayDisplay: {commands:?}"
    );
    assert_eq!(session.platform().display_reconcile_requests(), 1);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(
        session.platform().pending_timers().is_empty(),
        "zero overdue deadlines may remain after resync(Wake): {:?}",
        session.platform().pending_timers()
    );
    assert!(!session.machine().has_pending_timers());
    assert_surface_consistent(&session);
}

#[test]
fn disabled_calendar_never_emits_eventkit_commands_on_wake() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.resync(ResyncReason::Wake);

    let commands = session.platform().commands();
    assert!(
        !commands.iter().any(|cmd| matches!(
            cmd,
            PlatformCommand::InitCalendar
                | PlatformCommand::RequestCalendarAccess
                | PlatformCommand::RefreshCalendar { .. }
                | PlatformCommand::RecheckCalendarAuth
        )),
        "disabled calendar must emit zero EventKit commands on wake: {commands:?}"
    );
    assert!(commands.contains(&PlatformCommand::ProbeMediaNowPlaying));
    assert!(commands.contains(&PlatformCommand::ReconcileDisplays));
}

#[test]
fn overdue_hover_collapse_preview_and_transient_notices_are_reconciled_on_wake() {
    // 1. Expanded notch with pending HoverLeave collapse grace + transient battery alert.
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::NotchClicked);
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::PointerLeftNotch);
    let stale_leave_attempt = session
        .platform()
        .pending_timer(TimerKind::HoverLeave)
        .expect("HoverLeave timer armed")
        .0;
    session.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        70, true, false, false, None,
    ))));
    session.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        70, false, false, false, None,
    ))));
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::BatteryAlertDismiss)
            .is_some()
    );
    session.platform_mut().clear_commands();

    session.resync(ResyncReason::Wake);

    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none(),
        "stale HoverLeave must be cleared"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::BatteryAlertDismiss)
            .is_none(),
        "transient BatteryAlertDismiss must be cleared"
    );
    assert!(session.machine().battery().active_alert().is_none());
    // Any late delivery of the pre-wake attempt token must be ignored by the attempt fence.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::HoverLeave,
        attempt: stale_leave_attempt,
    });
    assert!(session.platform().commands().is_empty());
    assert_surface_consistent(&session);

    // 2. Paused media in MediaPauseIdleGrace + PreviewToggle.
    let mut paused_session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    paused_session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        PlaybackState::Playing,
    )));
    paused_session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        PlaybackState::Paused,
    )));
    assert!(
        paused_session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_some()
    );
    paused_session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 800 });
    assert!(
        paused_session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_some()
    );
    paused_session.platform_mut().clear_commands();

    paused_session.resync(ResyncReason::Wake);

    assert!(
        paused_session
            .platform()
            .pending_timer(TimerKind::MediaPauseIdleGrace)
            .is_none()
    );
    assert!(
        paused_session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none()
    );
    assert!(!paused_session.machine().is_media_active());
    assert_eq!(paused_session.machine().phase(), NotchPhase::WarmDormant);
    assert_surface_consistent(&paused_session);
}

#[test]
fn overnight_midnight_and_week_boundary_across_sleep_refreshes_calendar_day_cleanly() {
    let mut session = authorized_calendar_session();
    // Sunday 23:30 UTC of week 1 -> sleeps 9 hours -> Monday 08:30 UTC of week 2.
    let week1_start = 1_763_942_400; // Monday 2025-11-24 00:00 UTC
    let sunday_night = week1_start + 6 * SECONDS_PER_DAY + 23 * 3_600 + 1_800;
    let week2_start = week1_start + 7 * SECONDS_PER_DAY;
    let monday_morning = week2_start + 8 * 3_600 + 1_800;

    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_week(week1_start, 0, sunday_night),
        now_epoch_secs: sunday_night,
    });
    assert_eq!(session.machine().calendar().selected_day(), 6);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::CalendarMidnightRollover)
            .is_some()
    );

    session.dispatch(PlatformEvent::SystemWillSleep { now: 100.0 });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::CalendarMidnightRollover)
            .is_none(),
        "sleep must cancel stale midnight timer"
    );
    session.platform_mut().clear_commands();

    // Wake 9 hours later on Monday of the new week.
    session.dispatch(PlatformEvent::SystemDidWake {
        now: 100.0 + 9.0 * 3_600.0,
        wall_epoch_secs: monday_morning,
    });
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RefreshCalendar {
                week: CalendarWeekRequest::Today
            }),
        "wake across midnight must request Today's week"
    );
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().pending_timers().is_empty());

    // Platform delivers the fresh week 2 snapshot; Calendar must accept it even though week 1
    // had been pinned before sleep, advance selected_day to Monday (0), and arm a fresh timer.
    session.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: sample_week(week2_start, 0, monday_morning),
        now_epoch_secs: monday_morning,
    });
    assert_eq!(session.machine().calendar().selected_day(), 0);
    assert_eq!(
        session
            .machine()
            .calendar()
            .snapshot()
            .expect("new week loaded")
            .week_start_epoch_secs(),
        week2_start
    );
    let (_, next_midnight_delay) = session
        .platform()
        .pending_timer(TimerKind::CalendarMidnightRollover)
        .expect("fresh midnight rollover timer armed");
    assert!(next_midnight_delay > Duration::ZERO);
}

#[test]
fn sleep_and_wake_preserve_retained_surface_consistency_across_all_phases() {
    // A. WarmDormant + short sleep (< 60 s) stays WarmDormant with released GPU & future remaining timer.
    let mut short_sleep = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    short_sleep.dispatch(PlatformEvent::SystemWillSleep { now: 50.0 });
    assert!(short_sleep.machine().is_system_asleep());
    assert!(short_sleep.platform().pending_timers().is_empty());
    assert!(!short_sleep.platform().passive_edge_monitor_enabled());
    assert_surface_consistent(&short_sleep);

    short_sleep.dispatch(PlatformEvent::SystemDidWake {
        now: 60.0, // 10 s < 60 s deep_dormant_timeout
        wall_epoch_secs: 1_763_950_000,
    });
    assert!(!short_sleep.machine().is_system_asleep());
    assert_eq!(short_sleep.machine().phase(), NotchPhase::WarmDormant);
    assert!(short_sleep.platform().passive_edge_monitor_enabled());
    assert_surface_consistent(&short_sleep);
    let (_, remaining) = short_sleep
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("remaining DeepDormant timer re-armed for future");
    assert_eq!(remaining, Duration::from_secs(50));

    // B. WarmDormant + long sleep (>= 60 s) enters DeepDormant cleanly with zero timers.
    let mut long_sleep = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    long_sleep.dispatch(PlatformEvent::SystemWillSleep { now: 50.0 });
    long_sleep.dispatch(PlatformEvent::SystemDidWake {
        now: 200.0, // 150 s >= 60 s
        wall_epoch_secs: 1_763_950_150,
    });
    assert_eq!(long_sleep.machine().phase(), NotchPhase::DeepDormant);
    assert!(long_sleep.platform().pending_timers().is_empty());
    assert!(long_sleep.platform().passive_edge_monitor_enabled());
    assert_surface_consistent(&long_sleep);

    // C. CompactPill (actively playing) releases surface on sleep and restores cleanly on wake.
    let mut playing = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    playing.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track(
        PlaybackState::Playing,
    )));
    assert_eq!(playing.machine().phase(), NotchPhase::CompactPill);
    playing.dispatch(PlatformEvent::SystemWillSleep { now: 10.0 });
    assert_surface_consistent(&playing);
    playing.dispatch(PlatformEvent::SystemDidWake {
        now: 120.0,
        wall_epoch_secs: 1_763_950_120,
    });
    assert_eq!(playing.machine().phase(), NotchPhase::CompactPill);
    assert_surface_consistent(&playing);

    // D. Duplicate back-to-back SystemDidWake notifications are deduplicated.
    let resyncs_before = playing.machine().wake_resync_count();
    playing.platform_mut().clear_commands();
    playing.dispatch(PlatformEvent::SystemDidWake {
        now: 120.2,
        wall_epoch_secs: 1_763_950_120,
    });
    assert_eq!(playing.machine().wake_resync_count(), resyncs_before);
    assert!(
        playing.platform().commands().is_empty(),
        "duplicate wake within dedup window must emit zero commands"
    );
    assert!(
        playing
            .machine()
            .last_wake_resync()
            .is_some_and(|outcome| outcome.deduplicated)
    );
}

#[test]
fn sleep_and_wake_emit_structured_power_diagnostic_events() {
    let path = ensure_diag_started();
    let mut session = authorized_calendar_session();
    session.dispatch(PlatformEvent::SystemWillSleep { now: 10.0 });
    session.dispatch(PlatformEvent::SystemDidWake {
        now: 90.0,
        wall_epoch_secs: 1_763_950_090,
    });
    assert!(diag::flush(Duration::from_secs(2)));

    let log = fs::read_to_string(path).expect("read diagnostic log");
    assert!(
        log.lines()
            .any(|line| line.contains(" code=power.will_sleep ") && line.contains("phase=")),
        "power.will_sleep event missing from log:\n{log}"
    );
    let wake_line = log
        .lines()
        .find(|line| {
            line.contains(" code=power.wake_resync ")
                && line.contains("reason=wake")
                && line.contains("calendar_refreshed=true")
                && line.contains("media_probed=true")
                && line.contains("displays_reconciled=true")
                && line.contains("deduplicated=false")
        })
        .unwrap_or_else(|| panic!("power.wake_resync outcome missing from log:\n{log}"));
    assert!(
        wake_line.contains("phase_before=warm_dormant")
            && wake_line.contains("phase_after=deep_dormant"),
        "expected phase_before/phase_after on wake line: {wake_line}"
    );
}
