mod common;

use std::time::Duration;

use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::{DisplayGeometry, NotchDimensions, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{
    FakePlatform, OverlayInputMode, PlatformCommand, PlatformEvent, TimerKind,
};

fn sample_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: MediaProvider::AppleMusic.bundle_id().map(str::to_string),
        source_label: String::new(),
        track_id: "track-1".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: String::new(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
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

fn external_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "EXTERNAL-UUID".into(),
        display_id: 99,
        name: Some("External Monitor".into()),
        frame: Rect::new(0.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(0.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: true,
    }
}

// REG-021: see docs/regressions.md
#[test]
fn startup_enters_warm_dormant_with_passive_edge_monitor_and_deep_dormant_timer() {
    let platform = FakePlatform::new(vec![macbook_display()]);
    let session = NotchSession::start(NotchConfig::default(), platform);

    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.machine().is_dormant());
    assert_eq!(session.machine().geometry().width, 202.0);
    assert_eq!(session.machine().geometry().height, 38.0);
    assert!(!session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert_eq!(session.platform().overlay_input(), OverlayInputMode::None);
    assert!(session.platform().passive_edge_monitor_enabled());
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::warm_dormant_canvas_size())
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetOverlayDisplay {
                display_id: Some(42)
            })
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::EnterWarmDormant)
    );

    let (_, delay) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("deep-dormant one-shot timer must be scheduled on WarmDormant entry");
    assert_eq!(delay, Duration::from_secs(60));
    let (_, release_delay) = session
        .platform()
        .pending_timer(TimerKind::GpuRelease)
        .expect("short GPU-release timer must accompany the warm surface");
    assert_eq!(release_delay, glance_core::machine::GPU_RELEASE_DELAY);
    assert_eq!(session.platform().pending_timers().len(), 2);
}

#[test]
fn warm_dormant_arms_the_gpu_release_before_deep_dormant() {
    let session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );

    let (_, release_delay) = session
        .platform()
        .pending_timer(TimerKind::GpuRelease)
        .expect("WarmDormant must arm the short GPU release timer");
    assert_eq!(release_delay, glance_core::machine::GPU_RELEASE_DELAY);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some(),
        "the long DeepDormant timer still owns cache trimming"
    );
}

#[test]
fn the_gpu_release_releases_the_device_but_stays_warm_dormant() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    let (deep_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("deep-dormant timer");
    let (stale_release_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::GpuRelease)
        .expect("gpu-release timer");
    session.platform_mut().clear_commands();

    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::GpuRelease)
        .expect("gpu-release timer fires");
    session.dispatch(fired);

    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().surface_warm());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseGpuSurface)
    );
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::TrimEphemeralCaches),
        "the short release drops the device but keeps the caches a re-reveal can reuse"
    );
    assert_eq!(session.platform().cache_trim_count(), 0);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some_and(|(attempt, _)| attempt == deep_attempt),
        "the long deep dormant trim remains armed"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none()
    );

    // A stale completion cannot release a second time or move the phase.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::GpuRelease,
        attempt: stale_release_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().commands().is_empty());
}

// REG-023: see docs/regressions.md
#[test]
fn a_pending_reveal_cancels_the_release_and_an_early_leave_rewarms_it() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none(),
        "a hover that may expand must not race the release"
    );

    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("hover-enter timer fires");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(!session.platform().gpu_parked());

    session.dispatch(PlatformEvent::EscapePressed);
    // Escape's dismissal latch is cleared by a real pointer leave, exactly as a user's cursor
    // moving away would.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().surface_warm());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_some(),
        "collapsing back to WarmDormant re-arms the short release"
    );

    // A brief brush that never reaches the hover delay cancels the release while the pointer
    // is inside, then re-arms it once the pointer leaves.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none()
    );
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_some()
    );
    assert!(!session.platform().gpu_parked());
}

// REG-023: see docs/regressions.md
#[test]
fn a_released_warm_reveal_primes_the_expanded_canvas_before_the_prewarm() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    let released = session
        .platform_mut()
        .fire_timer(TimerKind::GpuRelease)
        .expect("release fires");
    session.dispatch(released);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().gpu_parked());
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::PointerEnteredNotch);
    let log = session.platform().commands();
    let resize = log
        .iter()
        .position(|command| {
            matches!(
                command,
                PlatformCommand::ResizeOverlay { width, height }
                    if (*width, *height) == NotchDimensions::overlay_canvas_size()
            )
        })
        .expect("a released warm reveal resizes to the expanded canvas while prewarming");
    let prewarm = log
        .iter()
        .position(|command| matches!(command, PlatformCommand::PrewarmOverlay))
        .expect("prewarm");
    assert!(
        resize < prewarm,
        "the expanded canvas must exist before the surface is created: {log:?}"
    );
}

#[test]
fn a_brief_brush_after_the_release_keeps_the_three_second_grace_then_releases_again() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    let release = session
        .platform_mut()
        .fire_timer(TimerKind::GpuRelease)
        .expect("first release");
    session.dispatch(release);
    assert!(session.platform().gpu_parked());

    // The brush prewarms a fresh surface, leaves before the hover delay, and re-arms the
    // short grace. The panel stays warm for the grace, then the reused deadline parks it.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().surface_warm());
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(!session.platform().gpu_parked());
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::GpuRelease)
        .expect("grace re-armed");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().surface_warm());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none()
    );
}

#[test]
fn drag_in_and_compact_media_cancel_the_release() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DragEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none(),
        "a file drag opens the Shelf and must keep the surface"
    );
    assert!(!session.platform().gpu_parked());

    session.dispatch(PlatformEvent::DragLeftNotch);
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().surface_warm());

    // Playback wakes the compact pill from the warm dormant shell: the visible pill owns the
    // surface, so the release is cancelled.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track()));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none()
    );

    // Playback stops, the pill becomes dormant again, and the release is armed afresh.
    session.dispatch(PlatformEvent::MediaPlaybackCleared);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_some()
    );
}

// REG-021, REG-022: see docs/regressions.md
#[test]
fn compact_pill_pointer_entry_arms_regions_and_wing_click_expands() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track()));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // Idle pill: click-through, with the native focus covering the whole 460 x 52 shape.
    assert_eq!(session.platform().overlay_input(), OverlayInputMode::None);
    assert_eq!(
        session.platform().passive_edge_focus(),
        Some(Rect::new(526.0, 0.0, 460.0, 52.0)),
        "the passive focus must be the visible pill, not the 680 pt canvas"
    );

    // Pointer entry (anywhere on the pill, wings included) arms Regions before the hover
    // delay, so a click in that window reaches Glance instead of the app underneath.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(
        session.platform().overlay_input(),
        OverlayInputMode::Regions
    );
    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Leaving the now-expanded notch returns the hover band to the top-edge notch.
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(
        session.platform().overlay_input(),
        OverlayInputMode::None,
        "outside the pill must stay click-through"
    );
}

#[test]
fn force_deep_dormant_cancels_the_short_release() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none()
    );
    assert!(!session.machine().has_pending_timers());
}

#[test]
fn deep_dormant_timer_parks_gpu_and_trims_caches_with_zero_remaining_timers() {
    let config = NotchConfig {
        deep_dormant_timeout: Duration::from_secs(45),
        ..NotchConfig::default()
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    session.platform_mut().clear_commands();

    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("pending deep-dormant timer fires");
    session.dispatch(fired);

    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.machine().is_dormant());
    assert!(!session.machine().has_pending_timers());
    assert!(session.platform().pending_timers().is_empty());
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().passive_edge_monitor_enabled());
    assert_eq!(session.platform().cache_trim_count(), 1);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ParkGpuSurface)
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::TrimEphemeralCaches)
    );
}

#[test]
fn hovering_from_warm_dormant_cancels_deep_dormant_fences_stale_attempts_and_rearms_on_early_leave()
{
    let config = NotchConfig {
        hover_delay: Duration::from_millis(220),
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    let (stale_deep_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("initial deep-dormant timer");
    session.platform_mut().clear_commands();

    // Pointer enters top-edge notch: cancels DeepDormant and schedules HoverEnter.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_none(),
        "DeepDormant must be cancelled while hovering"
    );
    let (stale_hover_attempt, hover_delay) = session
        .platform()
        .pending_timer(TimerKind::HoverEnter)
        .expect("hover-enter timer scheduled");
    assert_eq!(hover_delay, Duration::from_millis(220));

    // Stale DeepDormant completion arriving late must be ignored.
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::DeepDormant,
        attempt: stale_deep_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().gpu_parked());

    // Pointer leaves early -> cancels HoverEnter and re-arms a fresh DeepDormant attempt.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_none()
    );
    let (fresh_deep_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("DeepDormant re-armed on early leave");
    assert_ne!(stale_deep_attempt, fresh_deep_attempt);

    // Late stale HoverEnter must be fenced.
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::HoverEnter,
        attempt: stale_hover_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Re-entering and letting the fresh HoverEnter timer fire reveals ExpandedNotch.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("hover-enter timer fires");
    session.dispatch(fired);

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().dimensions(), NotchDimensions::expanded());
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert_eq!(
        session.platform().overlay_input(),
        OverlayInputMode::Regions
    );
    assert!(!session.platform().passive_edge_monitor_enabled());
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "hovering the notch must never take the keyboard from the frontmost app"
    );
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn clicking_the_shelf_tab_is_the_only_notch_key_request() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "clicking the Shelf tab enters the notch's explicit keyboard mode"
    );

    // Re-clicking the active Shelf tab after a release asks for the keys again, so a collapsed
    // and re-expanded Shelf can type on the first tab click.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys)
    );

    // Home is mouse-only.
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    assert_eq!(session.machine().active_tab(), NotchTab::Home);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::RequestOverlayKeys),
        "the Home tab never takes the keys"
    );
}

// REG-047: see docs/regressions.md
#[test]
fn collapsing_the_notch_releases_the_keys() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseOverlayKeys),
        "leaving the Shelf resigns the panel key so the previous app's key window returns"
    );

    // Deep Dormant/Park is also a release point.
    session.platform_mut().clear_commands();
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("deep-dormant timer fires");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseOverlayKeys)
    );
}

// REG-047: see docs/regressions.md
#[test]
fn collapsing_to_the_compact_pill_releases_the_keys() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseOverlayKeys),
        "the visible compact pill must resign the key instead of keeping it"
    );
}

#[test]
fn hovering_from_deep_dormant_prewarms_then_parks_on_brief_brush_and_wakes_after_hover_delay() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(30),

        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("enter deep dormant");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    session.platform_mut().clear_commands();

    // Brief cursor brush enters and leaves before the hover delay: the surface is prewarmed
    // (GPU unparked) but the notch never shows, and leaving parks it again.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().surface_warm());
    assert!(!session.platform().gpu_parked());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::PrewarmOverlay)
    );
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(!session.platform().surface_warm());
    assert!(session.platform().gpu_parked());
    assert!(session.platform().pending_timers().is_empty());

    // Sustained hover wakes cleanly from DeepDormant to ExpandedNotch.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    let hover = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("hover timer fires");
    session.dispatch(hover);

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::overlay_canvas_size())
    );
}

#[test]
fn file_drag_entry_wakes_immediately_onto_shelf_from_warm_or_deep_dormant_and_blocks_auto_collapse()
{
    let config = NotchConfig {
        hover_delay: Duration::from_millis(250),
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("enter deep dormant");
    session.dispatch(deep);
    session.platform_mut().clear_commands();

    // Dragging a file into the top edge wakes with zero hover delay straight onto Shelf.
    session.dispatch(PlatformEvent::DragEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert!(session.platform().pending_timers().is_empty());

    // Pointer leaving while drag is still active does not start collapse timer.
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().pending_timers().is_empty());

    // Once drag ends/leaves (and pointer is outside), leave grace collapses back to WarmDormant.
    session.dispatch(PlatformEvent::DragLeftNotch);
    let leave = session
        .platform_mut()
        .fire_timer(TimerKind::HoverLeave)
        .expect("hover-leave timer scheduled after drag ends");
    session.dispatch(leave);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().passive_edge_monitor_enabled());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some()
    );
}

#[test]
fn media_and_battery_live_activities_wake_to_compact_pill_and_return_to_warm_dormant_when_idle() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::ZERO,
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("enter deep dormant");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    session.platform_mut().clear_commands();

    // Music playback starts -> wakes DeepDormant into CompactPill.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::compact_pill_canvas_size())
    );
    assert!(session.platform().pending_timers().is_empty());

    // Hovering CompactPill expands to ExpandedNotch; leaving collapses back to CompactPill.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // Battery alert starts concurrently; stopping music alone keeps CompactPill active.
    session.dispatch(PlatformEvent::BatteryAlertChanged { active: true });
    session.dispatch(PlatformEvent::MediaActivityChanged { active: false });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // Once battery alert also finishes, transitions to WarmDormant and arms DeepDormant.
    session.dispatch(PlatformEvent::BatteryAlertChanged { active: false });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().passive_edge_monitor_enabled());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some()
    );
}

#[test]
fn close_fence_blocks_auto_collapse_until_released_and_escape_or_toggle_still_dismisses() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::from_millis(300),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        FakePlatform::new(vec![macbook_display()]),
    );

    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Open share/AirDrop close fence -> pointer leaving must not schedule collapse.
    session.dispatch(PlatformEvent::SetCloseFence { fenced: true });
    session.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().pending_timers().is_empty());

    // Releasing the close fence while pointer is outside resumes leave grace delay.
    session.dispatch(PlatformEvent::SetCloseFence { fenced: false });
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_some()
    );

    // Pressing Escape collapses immediately to WarmDormant and cancels HoverLeave.
    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverLeave)
            .is_none()
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some()
    );
}

#[test]
fn force_deep_dormant_immediately_parks_gpu_trims_caches_and_zero_timeout_skips_warm_wait() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::ZERO,
            deep_dormant_timeout: Duration::ZERO,

            hover_wake_in_fullscreen: true,
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    // Zero deep-dormant timeout goes straight to DeepDormant at startup.
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert_eq!(session.platform().cache_trim_count(), 1);
    assert!(session.platform().pending_timers().is_empty());

    // Wake via click, then invoke ForceDeepDormant -> immediately parks and trims again.
    session.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert_eq!(session.platform().cache_trim_count(), 2);
    assert!(session.platform().pending_timers().is_empty());

    // Duplicate ForceDeepDormant remains DeepDormant and still performs cache trim idempotently.
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.platform().cache_trim_count(), 3);
}

#[test]
fn displays_changed_recalculates_notch_geometry_and_updates_target_display() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DisplaysChanged(vec![external_display()]));

    assert!(!session.machine().geometry().has_hardware_notch);
    assert_eq!(session.machine().geometry().width, 185.0);
    assert_eq!(session.machine().geometry().height, 25.0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetOverlayDisplay {
            display_id: Some(99)
        }]
    );
}

#[test]
fn updating_deep_dormant_timeout_reschedules_or_immediately_parks_when_warm_dormant() {
    let mut session = NotchSession::start(
        NotchConfig {
            deep_dormant_timeout: Duration::from_secs(60),
            ..NotchConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    let (old_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("initial 60s timer");

    session.update_config(NotchConfig {
        deep_dormant_timeout: Duration::from_secs(15),
        ..NotchConfig::default()
    });
    let (new_attempt, delay) = session
        .platform()
        .pending_timer(TimerKind::DeepDormant)
        .expect("rescheduled 15s timer");
    assert_ne!(old_attempt, new_attempt);
    assert_eq!(delay, Duration::from_secs(15));

    // Stale 60s attempt must be fenced.
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::DeepDormant,
        attempt: old_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Updating timeout to zero immediately parks GPU surface.
    session.update_config(NotchConfig {
        deep_dormant_timeout: Duration::ZERO,
        ..NotchConfig::default()
    });
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn exhaustive_event_walk_maintains_zero_illegal_states_and_strict_platform_invariants() {
    common::for_each_seed(0x5EED_CAFE_1234_ABCD, walk_notch_machine);
}

fn walk_notch_machine(mut seed: u64) {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::from_millis(200),
            leave_delay: Duration::from_millis(250),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        FakePlatform::new(vec![macbook_display()]),
    );

    let mut next_u32 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 32) as u32
    };

    for step in 0..2_000 {
        let choice = next_u32() % 15;
        let event = match choice {
            0 => PlatformEvent::PointerEnteredNotch,
            1 => PlatformEvent::PointerLeftNotch,
            2 => PlatformEvent::DragEnteredNotch,
            3 => PlatformEvent::DragLeftNotch,
            4 => PlatformEvent::NotchClicked,
            5 => PlatformEvent::ToggleNotch,
            6 => PlatformEvent::EscapePressed,
            7 => PlatformEvent::MediaActivityChanged { active: true },
            8 => PlatformEvent::MediaActivityChanged { active: false },
            9 => PlatformEvent::BatteryAlertChanged { active: true },
            10 => PlatformEvent::BatteryAlertChanged { active: false },
            11 => PlatformEvent::SetCloseFence { fenced: true },
            12 => PlatformEvent::SetCloseFence { fenced: false },
            13 => PlatformEvent::ForceDeepDormant,
            _ => {
                // Fire either an active timer or a stale/synthetic attempt. A synthetic attempt
                // must never equal the one the platform is holding (see
                // `common::stale_timer_event`).
                let kinds = [
                    TimerKind::HoverEnter,
                    TimerKind::HoverLeave,
                    TimerKind::DeepDormant,
                ];
                let kind = kinds[(next_u32() as usize) % kinds.len()];
                if (next_u32() & 1) == 0 {
                    if let Some(ev) = session.platform_mut().fire_timer(kind) {
                        ev
                    } else {
                        common::stale_timer_event(session.platform(), kind, next_u32() % 5)
                    }
                } else {
                    common::stale_timer_event(session.platform(), kind, next_u32() % 5)
                }
            }
        };

        session.dispatch(event.clone());

        let m = session.machine();
        let p = session.platform();
        assert_eq!(
            p.overlay_visible(),
            m.is_visible(),
            "step {step} ({event:?}): overlay_visible mismatch in {:?}",
            m.phase()
        );
        assert_eq!(
            p.gpu_parked(),
            m.is_deep_dormant() && !p.surface_warm(),
            "step {step} ({event:?}): parking must match DeepDormant or an in-flight prewarm in {:?}",
            m.phase()
        );
        assert_eq!(
            p.passive_edge_monitor_enabled(),
            m.is_dormant() || m.is_compact_pill(),
            "step {step} ({event:?}): passive monitor mismatch in {:?}",
            m.phase()
        );
        assert_eq!(
            p.overlay_input(),
            if m.is_compact_pill() {
                if m.is_pointer_inside() {
                    OverlayInputMode::Regions
                } else {
                    OverlayInputMode::None
                }
            } else if m.is_visible() {
                OverlayInputMode::Regions
            } else {
                OverlayInputMode::None
            },
            "step {step} ({event:?}): overlay input mismatch in {:?}",
            m.phase()
        );

        match m.phase() {
            NotchPhase::WarmDormant => {
                assert!(p.pending_timer(TimerKind::HoverLeave).is_none());
                assert!(!m.has_live_activity());
            }
            NotchPhase::DeepDormant => {
                assert!(p.pending_timer(TimerKind::HoverLeave).is_none());
                assert!(p.pending_timer(TimerKind::DeepDormant).is_none());
            }
            NotchPhase::CompactPill => {
                assert!(m.has_live_activity());
                assert!(p.pending_timer(TimerKind::HoverLeave).is_none());
                assert!(p.pending_timer(TimerKind::DeepDormant).is_none());
            }
            NotchPhase::ExpandedNotch => {
                assert!(p.pending_timer(TimerKind::HoverEnter).is_none());
                assert!(p.pending_timer(TimerKind::DeepDormant).is_none());
            }
        }
    }
}

// REG-022: see docs/regressions.md
#[test]
fn compact_pill_armed_with_pointer_inside_arms_hover_and_regions() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track()));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // The passive monitor is armed while the cursor is already on a wing: the pill must arm
    // Regions for clicks and the ordinary hover delay for the reveal.
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert_eq!(
        session.platform().overlay_input(),
        OverlayInputMode::Regions
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some(),
        "a stationary wing hover must arm the normal reveal delay"
    );
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::HoverEnter)
        .expect("hover delay fires");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

#[test]
fn opening_settings_releases_the_idle_overlay_and_suspends_the_hover_wake() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    assert!(!session.platform().gpu_parked());

    session.dispatch(PlatformEvent::SettingsOpened);

    assert!(session.machine().settings_open());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().overlay_visible());
    assert!(!session.platform().passive_edge_monitor_enabled());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseGpuSurface),
        "the idle notch must give its Rune device back while Settings is open"
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::GpuRelease)
            .is_none(),
        "the device is already released; a later release timer would be stale"
    );
}

#[test]
fn opening_settings_while_expanded_hides_the_notch_without_showing_it_again() {
    let mut session = NotchSession::start(
        NotchConfig {
            hover_delay: Duration::ZERO,
            ..NotchConfig::default()
        },
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().overlay_visible());
    let before = session.platform().commands().len();

    session.dispatch(PlatformEvent::SettingsOpened);

    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().gpu_parked());
    assert!(
        !session.platform().commands()[before..].contains(&PlatformCommand::ShowOverlay),
        "Settings must not be covered by a queued reveal"
    );
}

#[test]
fn settings_open_suppresses_hover_prewarm_until_it_closes() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::SettingsOpened);
    let before = session.platform().commands().len();

    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        !session.platform().commands()[before..].contains(&PlatformCommand::PrewarmOverlay),
        "a hover wake must not recreate the device over Settings"
    );
    assert!(session.platform().gpu_parked());

    session.dispatch(PlatformEvent::SettingsClosed);
    assert!(!session.machine().settings_open());
    assert!(session.platform().passive_edge_monitor_enabled());
    let before = session.platform().commands().len();
    session.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(
        session.platform().commands()[before..].contains(&PlatformCommand::PrewarmOverlay),
        "the next hover after Settings closes prewarms the device again"
    );
    assert!(!session.platform().gpu_parked());
}

#[test]
fn a_live_compact_pill_keeps_its_device_while_settings_is_open() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(sample_track()));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    let before = session.platform().commands().len();

    session.dispatch(PlatformEvent::SettingsOpened);

    assert_eq!(
        session.machine().phase(),
        NotchPhase::CompactPill,
        "a live pill is app activity, not an idle notch"
    );
    assert!(
        !session.platform().commands()[before..].contains(&PlatformCommand::ReleaseGpuSurface),
        "the visible live pill owns the device"
    );
    assert!(!session.platform().passive_edge_monitor_enabled());

    session.dispatch(PlatformEvent::SettingsClosed);
    assert!(session.platform().passive_edge_monitor_enabled());
    assert_eq!(
        session.platform().passive_edge_focus(),
        Some(Rect::new(526.0, 0.0, 460.0, 52.0)),
        "closing Settings restores the wider pill focus the open cleared"
    );
}

// REG-150, REG-193: see docs/regressions.md
#[test]
fn preview_reveals_then_collapses_on_its_timer_and_every_user_action_cancels_it() {
    let platform = FakePlatform::new(vec![macbook_display()]);
    let mut session = NotchSession::start(NotchConfig::default(), platform);

    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    let (_, delay) = session
        .platform()
        .pending_timer(TimerKind::PreviewToggle)
        .expect("preview must arm one auto-collapse timer");
    assert_eq!(delay, Duration::from_secs(1));
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::PreviewToggle)
        .expect("preview timer");
    session.dispatch(fired);
    assert_eq!(
        session.machine().phase(),
        NotchPhase::WarmDormant,
        "the preview timer collapses the notch"
    );

    // A user hover takes over: the pending auto-collapse is cancelled and the notch stays.
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none(),
        "hover must cancel the preview auto-collapse"
    );
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // A user toggle collapses immediately; the cancelled timer can never fire afterwards.
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        session
            .platform_mut()
            .fire_timer(TimerKind::PreviewToggle)
            .is_none(),
        "a cancelled preview timer must not survive a user toggle"
    );

    // Closing Settings ends the preview through the ordinary collapse path, so the notch is
    // never left expanded without a deadline (03-F2).
    session.dispatch(PlatformEvent::SettingsOpened);
    session.dispatch(PlatformEvent::PreviewNotch { duration_ms: 1000 });
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.dispatch(PlatformEvent::SettingsClosed);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::PreviewToggle)
            .is_none(),
        "closing Settings must cancel the preview auto-collapse"
    );
    assert_eq!(
        session.machine().phase(),
        NotchPhase::WarmDormant,
        "ending the preview must collapse the notch instead of leaving it expanded"
    );
}

#[test]
fn compact_pill_layout_none_keeps_music_dormant_but_battery_alerts_still_show() {
    let config = AppConfig {
        compact_pill_layout: CompactPillLayout::None,
        ..AppConfig::default()
    };
    let mut session =
        NotchSession::start_with_config(config, FakePlatform::new(vec![macbook_display()]));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Music alone must never wake the automatic pill.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());

    // A battery alert is a different live activity and keeps working.
    session.dispatch(PlatformEvent::BatteryAlertChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    assert_eq!(
        session.machine().dimensions(),
        NotchDimensions::compact_battery_pill(session.machine().geometry())
    );

    // Clearing the alert with music still active returns to dormancy, not the music pill.
    session.dispatch(PlatformEvent::BatteryAlertChanged { active: false });
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());
}

#[test]
fn compact_pill_layout_minimal_sizes_tight_wings_and_follows_live_config_changes() {
    let config = AppConfig {
        compact_pill_layout: CompactPillLayout::Minimal,
        ..AppConfig::default()
    };
    let mut session =
        NotchSession::start_with_config(config.clone(), FakePlatform::new(vec![macbook_display()]));
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    let geometry = session.machine().geometry();
    let minimal = NotchDimensions::compact_pill_for_layout(geometry, CompactPillLayout::Minimal);
    let full = NotchDimensions::compact_pill(geometry);
    assert_eq!(session.machine().dimensions(), minimal);
    assert_eq!(
        minimal.core_width,
        geometry.width + 2.0 * NotchDimensions::COMPACT_MINIMAL_WING_WIDTH
    );
    assert!(minimal.total_width() < full.total_width());
    let focus = session.platform().passive_edge_focus().expect("pill focus");
    assert!((focus.width - minimal.total_width()).abs() < 0.01);

    // None while the pill is live drops it to WarmDormant without a music wake.
    let mut none = config.clone();
    none.compact_pill_layout = CompactPillLayout::None;
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(none)));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Back to Full with music active restores the shipped pill.
    let mut full_config = config.clone();
    full_config.compact_pill_layout = CompactPillLayout::Full;
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(full_config)));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().dimensions(),
        NotchDimensions::compact_pill(geometry)
    );
    let full_focus = session
        .platform()
        .passive_edge_focus()
        .expect("full pill focus");
    assert!((full_focus.width - full.total_width()).abs() < 0.01);
}

#[test]
fn overlay_focus_loss_while_expanded_requests_pointer_resync_and_stays_open_when_inside() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);

    // Switch Now -> Shelf -> Now: returning to Home emits ReleaseOverlayKeys.
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ReleaseOverlayKeys)
    );

    // AppKit delivers resignKey -> Rune cancels pointer (PointerLeftNotch) then delivers
    // OverlayFocusLost in the same frame. The machine asks the host to re-sync the live pointer.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::PointerLeftNotch);
    session.dispatch(PlatformEvent::OverlayFocusLost);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::ResyncOverlayPointer),
        "focus loss while expanded must ask the host to re-sync the live pointer"
    );

    // Host sees cursor still over Now and re-delivers hover entry, canceling HoverLeave.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform_mut()
            .fire_timer(TimerKind::HoverLeave)
            .is_none(),
        "re-synced pointer entry must cancel the pending HoverLeave timer"
    );
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Home);
}

#[test]
fn overlay_focus_loss_outside_expanded_or_when_settings_open_emits_no_pointer_resync() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    };
    let mut session = NotchSession::start(config, FakePlatform::new(vec![macbook_display()]));

    // WarmDormant: no resync.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::OverlayFocusLost);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ResyncOverlayPointer)
    );

    // CompactPill: no resync.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::OverlayFocusLost);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ResyncOverlayPointer)
    );

    // After Escape collapses from Shelf: already collapsed, so resignKey emits no resync.
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
    session.dispatch(PlatformEvent::EscapePressed);
    assert_ne!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::OverlayFocusLost);
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::ResyncOverlayPointer)
    );
}
