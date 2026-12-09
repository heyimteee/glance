mod common;

use glance_core::battery::BatterySnapshot;
use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::display::{DisplayFullscreenState, DisplayGeometry, Rect};
use glance_core::machine::{NotchPhase, NotchSession};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{
    FakePlatform, OverlayInputMode, PlatformCommand, PlatformEvent, TimerKind,
};

/// 14-inch MacBook Pro with a `224 × 38` hardware notch (`1512 - 646 - 646 + 4 = 224`).
fn macbook_notched(display_id: u32, is_primary: bool) -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-NOTCH-UUID".into(),
        display_id,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 646.0,
        aux_top_right_width: 646.0,
        is_primary,
    }
}

/// External non-notched Studio Display (`2560 × 1440`, `25 pt` menu bar).
fn external_studio(display_id: u32, x: f32, is_primary: bool) -> DisplayGeometry {
    DisplayGeometry {
        uuid: "STUDIO-DISPLAY-UUID".into(),
        display_id,
        name: Some("Studio Display".into()),
        frame: Rect::new(x, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(x, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary,
    }
}

/// Secondary external 4K monitor (`1920 × 1080` logical, `24 pt` menu bar).
fn external_dell(display_id: u32, x: f32) -> DisplayGeometry {
    DisplayGeometry {
        uuid: "DELL-4K-UUID".into(),
        display_id,
        name: Some("DELL U2723QE".into()),
        frame: Rect::new(x, 0.0, 1920.0, 1080.0),
        visible_frame: Rect::new(x, 24.0, 1920.0, 1056.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    }
}

// REG-T139-1: see docs/regressions.md
#[test]
fn an_unrelated_screen_parameter_change_keeps_the_compact_pill_wing_focus() {
    let mut session = NotchSession::start_with_config(
        AppConfig::default(),
        FakePlatform::new(vec![macbook_notched(1, true)]),
    );
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    let expected = session
        .machine()
        .active_display()
        .expect("primary display")
        .compact_pill_rect(session.machine().geometry());
    assert_eq!(session.platform().passive_edge_focus(), Some(expected));
    session.platform_mut().clear_commands();

    // Connecting an unrelated monitor is a screen-parameter notification on the same target:
    // the machine must re-publish the pill's exact input shape so its wings still hover.
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_studio(2, 1512.0, false),
    ]));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(session.platform().passive_edge_focus(), Some(expected));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetPassiveEdgeFocus(Some(expected))),
        "an unchanged target display must still re-publish the compact pill focus rect"
    );

    // The same notification with an identical list must not confuse the selection either.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_studio(2, 1512.0, false),
    ]));
    assert_eq!(session.platform().passive_edge_focus(), Some(expected));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
}

// REG-140: see docs/regressions.md
#[test]
fn preferred_display_uuid_pins_glance_falls_back_on_disconnect_and_restores_on_reconnect() {
    let config = AppConfig {
        preferred_display_uuid: Some("studio-display-uuid".into()),
        auto_switch_display: true,
        ..AppConfig::default()
    };
    let platform = FakePlatform::new(vec![
        macbook_notched(1, true),
        external_studio(2, 1512.0, false),
    ]);

    let mut session = NotchSession::start_with_config(config, platform);

    // Pinned to external Studio Display by persistent UUID (case-insensitive) despite MacBook being primary.
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(
        session.machine().active_display().map(|d| d.uuid.as_str()),
        Some("STUDIO-DISPLAY-UUID")
    );
    assert_eq!(session.platform().overlay_display_id(), Some(2));
    assert!(!session.machine().geometry().has_hardware_notch);
    assert_eq!(session.machine().geometry().width, 185.0);
    assert_eq!(session.machine().geometry().height, 25.0);
    assert!(session.platform().passive_edge_monitor_enabled());

    // Disconnect preferred Studio Display -> auto-switch falls back to notched MacBook (224x38).
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DisplaysChanged(vec![macbook_notched(
        1, true,
    )]));

    assert_eq!(
        session.machine().active_display().map(|d| d.uuid.as_str()),
        Some("MACBOOK-NOTCH-UUID")
    );
    assert_eq!(session.platform().overlay_display_id(), Some(1));
    assert!(session.machine().geometry().has_hardware_notch);
    assert_eq!(session.machine().geometry().width, 224.0);
    assert_eq!(session.machine().geometry().height, 38.0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetOverlayDisplay {
            display_id: Some(1)
        }]
    );

    // Reconnect Studio Display with a brand-new CGDirectDisplayID (77) -> restores automatically by UUID.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_studio(77, 1512.0, false),
    ]));

    assert_eq!(
        session.machine().active_display().map(|d| d.uuid.as_str()),
        Some("STUDIO-DISPLAY-UUID")
    );
    assert_eq!(session.platform().overlay_display_id(), Some(77));
    assert!(!session.machine().geometry().has_hardware_notch);
    assert_eq!(session.machine().geometry().width, 185.0);
    assert_eq!(session.machine().geometry().height, 25.0);
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetOverlayDisplay {
            display_id: Some(77)
        }]
    );
}

// REG-140: see docs/regressions.md
#[test]
fn auto_switch_disabled_suspends_overlay_and_passive_hover_on_disconnect_and_restores_on_reconnect()
{
    let config = AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: false,
        ..AppConfig::default()
    };

    // 1. Startup while preferred display is already disconnected stays cleanly suspended.
    let startup_suspended = NotchSession::start_with_config(
        config.clone(),
        FakePlatform::new(vec![macbook_notched(1, true)]),
    );
    assert!(startup_suspended.machine().is_display_suspended());
    assert_eq!(startup_suspended.machine().phase(), NotchPhase::DeepDormant);
    assert!(startup_suspended.platform().gpu_parked());
    assert!(!startup_suspended.platform().overlay_visible());
    assert!(!startup_suspended.platform().passive_edge_monitor_enabled());
    assert_eq!(startup_suspended.platform().overlay_display_id(), None);
    assert!(startup_suspended.platform().pending_timers().is_empty());

    // 2. Active session pinned on Studio with CompactPill live activity -> disconnect suspends cleanly.
    let mut session = NotchSession::start_with_config(
        config,
        FakePlatform::new(vec![
            macbook_notched(1, true),
            external_studio(2, 1512.0, false),
        ]),
    );
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DisplaysChanged(vec![macbook_notched(
        1, true,
    )]));

    assert!(session.machine().is_display_suspended());
    assert_eq!(session.machine().active_display(), None);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().overlay_visible());
    assert!(!session.platform().passive_edge_monitor_enabled());
    assert!(session.platform().pending_timers().is_empty());
    assert!(
        !session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetOverlayDisplay {
                display_id: Some(1)
            }),
        "must NEVER relocate overlay onto MacBook when auto_switch_display is false"
    );

    // Zero phantom wakeups while suspended (pointer, drag, click, toggle all ignored).
    session.platform_mut().clear_commands();
    for ev in [
        PlatformEvent::PointerEnteredNotch,
        PlatformEvent::DragEnteredNotch,
        PlatformEvent::NotchClicked,
        PlatformEvent::ToggleNotch,
    ] {
        session.dispatch(ev);
        assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
        assert!(session.platform().gpu_parked());
        assert!(!session.platform().passive_edge_monitor_enabled());
    }
    let actionable: Vec<_> = session
        .platform()
        .commands()
        .iter()
        .filter(|command| !matches!(command, PlatformCommand::HoverTrace { .. }))
        .cloned()
        .collect();
    assert!(
        actionable.is_empty(),
        "only diagnostics may be emitted while suspended: {actionable:?}"
    );

    // 3. Reconnecting Studio (new CGDirectDisplayID 88) restores overlay & live CompactPill.
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_studio(88, 1512.0, false),
    ]));
    assert!(!session.machine().is_display_suspended());
    assert_eq!(session.platform().overlay_display_id(), Some(88));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());

    // 4. Idle disconnect -> reconnect keeps GPU parked in DeepDormant while re-arming passive hover.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: false });
    session.dispatch(PlatformEvent::DisplaysChanged(vec![macbook_notched(
        1, true,
    )]));
    assert!(session.machine().is_display_suspended());
    assert!(!session.platform().passive_edge_monitor_enabled());

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_studio(91, 1512.0, false),
    ]));
    assert!(!session.machine().is_display_suspended());
    assert_eq!(session.platform().overlay_display_id(), Some(91));
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(session.platform().passive_edge_monitor_enabled());
}

#[test]
fn auto_switch_enabled_follows_active_display_hint_when_preferred_disconnected_and_applies_config_dynamically()
 {
    let config = AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: true,
        ..AppConfig::default()
    };
    let mut session = NotchSession::start_with_config(
        config.clone(),
        FakePlatform::new(vec![
            macbook_notched(1, true),
            external_studio(2, 1512.0, false),
            external_dell(3, -1920.0),
        ]),
    );
    assert_eq!(session.platform().overlay_display_id(), Some(2));

    // Active display hint while preferred display is connected does NOT pull Glance off preferred.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ActiveDisplayChanged {
        display_uuid: Some("DELL-4K-UUID".into()),
    });
    assert_eq!(session.platform().overlay_display_id(), Some(2));
    assert!(session.platform().commands().is_empty());

    // Disconnecting Studio falls back to active display hint (Dell, id=3).
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_dell(3, -1920.0),
    ]));
    assert_eq!(
        session.machine().active_display().map(|d| d.uuid.as_str()),
        Some("DELL-4K-UUID")
    );
    assert_eq!(session.platform().overlay_display_id(), Some(3));
    assert_eq!(session.machine().geometry().height, 24.0);

    // Switching active window to MacBook while in fallback moves Glance to MacBook (224x38).
    session.dispatch(PlatformEvent::ActiveDisplayChanged {
        display_uuid: Some("MACBOOK-NOTCH-UUID".into()),
    });
    assert_eq!(
        session.machine().active_display().map(|d| d.uuid.as_str()),
        Some("MACBOOK-NOTCH-UUID")
    );
    assert_eq!(session.platform().overlay_display_id(), Some(1));
    assert_eq!(session.machine().geometry().width, 224.0);
    assert_eq!(session.machine().geometry().height, 38.0);

    // Dynamically updating config to pin Dell immediately moves Glance and persists config.
    session.platform_mut().clear_commands();
    let updated = AppConfig {
        preferred_display_uuid: Some("DELL-4K-UUID".into()),
        ..config
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(updated.clone())));
    assert_eq!(session.platform().overlay_display_id(), Some(3));
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetOverlayDisplay {
                display_id: Some(3)
            })
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SaveConfig(Box::new(updated)))
    );
}

// REG-140: see docs/regressions.md
#[test]
fn arrangement_and_resolution_change_on_same_display_recalculates_notch_geometry_and_repositions_overlay()
 {
    let config = AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: true,
        ..AppConfig::default()
    };
    let initial = external_studio(2, 1512.0, false);
    let mut session = NotchSession::start_with_config(
        config,
        FakePlatform::new(vec![macbook_notched(1, true), initial.clone()]),
    );
    session.platform_mut().clear_commands();

    // Identical display snapshot is a strict no-op.
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        initial,
    ]));
    assert!(session.platform().commands().is_empty());

    // Same display_id=2 rearranges to the left & updates scaled resolution + 30pt menu bar.
    let rearranged = DisplayGeometry {
        uuid: "STUDIO-DISPLAY-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(-1920.0, -100.0, 1920.0, 1080.0),
        visible_frame: Rect::new(-1920.0, -70.0, 1920.0, 1050.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    };
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        rearranged.clone(),
    ]));

    assert_eq!(session.machine().geometry().height, 30.0);
    assert_eq!(
        session
            .machine()
            .active_display()
            .map(DisplayGeometry::top_edge_wake_rect),
        Some(rearranged.top_edge_wake_rect())
    );
    assert_eq!(
        session.platform().commands(),
        &[PlatformCommand::SetOverlayDisplay {
            display_id: Some(2)
        }]
    );
}

fn playing_track(provider: MediaProvider, id: &str) -> MediaTrack {
    MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: id.into(),
        title: "Test Track".into(),
        artist: "Test Artist".into(),
        album: "Test Album".into(),
        duration_secs: 200.0,
        position_secs: 20.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: Some(id.into()),
    }
}

fn fullscreen_on(uuid: &str, bundle_ids: &[&str]) -> DisplayFullscreenState {
    DisplayFullscreenState {
        display_uuid: uuid.into(),
        is_fullscreen: true,
        app_bundle_ids: bundle_ids.iter().map(|s| (*s).into()).collect(),
    }
}

#[test]
fn fullscreen_auto_hide_any_app_hides_closed_compact_pill_respects_tier0_dormancy_and_restores_on_exit()
 {
    let config = AppConfig {
        preferred_display_uuid: Some("MACBOOK-NOTCH-UUID".into()),
        fullscreen_auto_hide: FullscreenAutoHide::AnyApp,
        ..AppConfig::default()
    };
    let mut session = NotchSession::start_with_config(
        config,
        FakePlatform::new(vec![
            macbook_notched(1, true),
            external_studio(2, 1512.0, false),
        ]),
    );

    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        MediaProvider::Spotify,
        "sp-1",
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());

    // 1. Full-screen on the OTHER display (Studio) must NOT hide Glance on MacBook.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "STUDIO-DISPLAY-UUID",
        &["com.apple.Safari"],
    )]));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    assert!(session.platform().commands().is_empty());

    // 2. Full-screen Safari on active MacBook auto-hides the closed CompactPill -> WarmDormant.
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "MACBOOK-NOTCH-UUID",
        &["com.apple.Safari"],
    )]));
    assert!(session.machine().is_active_display_fullscreen());
    assert!(session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());
    assert_eq!(session.platform().overlay_input(), OverlayInputMode::None);
    assert!(session.platform().passive_edge_monitor_enabled());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some(),
        "auto-hidden WarmDormant must arm DeepDormant timer to park Metal during long playback"
    );

    // 3. Quiet window expires -> parks Metal in DeepDormant with zero leaked surfaces or timers.
    let deep_ev = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("pending DeepDormant timer");
    session.dispatch(deep_ev);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().pending_timers().is_empty());

    // 4. Transient battery plug-in while auto-hidden in DeepDormant must NOT wake CompactPill.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        60, false, false, false, None,
    ))));
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        60,
        true,
        true,
        false,
        Some(40),
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(!session.platform().overlay_visible());

    // 5. Explicit user toggle still expands ExpandedNotch; Escape returns straight to WarmDormant
    //    (auto-hidden), never back to CompactPill while still full-screen.
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(session.platform().overlay_visible());

    session.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());

    // 6. Exiting full-screen immediately restores CompactPill because music is still playing.
    session.dispatch(PlatformEvent::FullscreenStateChanged(Vec::new()));
    assert!(!session.machine().is_active_display_fullscreen());
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());

    // 7. Re-enter full-screen -> park -> clear media -> exit full-screen stays cleanly DeepDormant.
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "MACBOOK-NOTCH-UUID",
        &["com.apple.Safari"],
    )]));
    let deep_ev = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("pending DeepDormant timer");
    session.dispatch(deep_ev);
    session.dispatch(PlatformEvent::MediaPlaybackCleared);
    let _ = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss);
    session.dispatch(PlatformEvent::BatteryAlertChanged { active: false });
    // Ensure battery alert dismissed before testing silent exit.
    if let Some(ev) = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
    {
        session.dispatch(ev);
    }
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::FullscreenStateChanged(Vec::new()));
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
    assert!(session.platform().commands().is_empty());
}

#[test]
fn fullscreen_auto_hide_never_keeps_compact_pill_visible_on_fullscreen_display() {
    let config = AppConfig {
        fullscreen_auto_hide: FullscreenAutoHide::Never,
        ..AppConfig::default()
    };
    let mut session =
        NotchSession::start_with_config(config, FakePlatform::new(vec![macbook_notched(1, true)]));

    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        MediaProvider::Spotify,
        "sp-never",
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    session.platform_mut().clear_commands();

    // Even when the playing app itself (Spotify) is full-screen, `Never` keeps CompactPill visible.
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "MACBOOK-NOTCH-UUID",
        &["com.spotify.client"],
    )]));
    assert!(session.machine().is_active_display_fullscreen());
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
    assert!(session.platform().commands().is_empty());
}

#[test]
fn fullscreen_auto_hide_now_playing_only_matches_active_media_app_split_view_and_provider_switches()
{
    let config = AppConfig {
        fullscreen_auto_hide: FullscreenAutoHide::NowPlayingOnly,
        ..AppConfig::default()
    };
    let mut session =
        NotchSession::start_with_config(config, FakePlatform::new(vec![macbook_notched(1, true)]));

    // Spotify is playing.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        MediaProvider::Spotify,
        "sp-1",
    )));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // 1. Unrelated full-screen app (Safari) must NOT hide Spotify's CompactPill.
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "MACBOOK-NOTCH-UUID",
        &["com.apple.Safari"],
    )]));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // 2. Spotify in Split View full-screen (secondary tile) MUST auto-hide!
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "macbook-notch-uuid",
        &["com.apple.finder", "com.spotify.client"],
    )]));
    assert!(session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());

    // 3. Switching playback to Apple Music while Spotify remains full-screen immediately restores CompactPill.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        MediaProvider::AppleMusic,
        "am-1",
    )));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());

    // 4. Apple Music enters full-screen -> auto-hides immediately.
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "MACBOOK-NOTCH-UUID",
        &["com.apple.Music"],
    )]));
    assert!(session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // 5. Media stops; battery alert triggers while Apple Music is full-screen -> no now-playing
    //    app is active, so `NowPlayingOnly` allows the transient battery alert pill to show.
    session.dispatch(PlatformEvent::MediaPlaybackCleared);
    session.dispatch(PlatformEvent::BatteryAlertChanged { active: true });
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
}

#[test]
fn display_fallback_and_dynamic_fullscreen_policy_config_updates_reconcile_auto_hide_immediately() {
    let config = AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: true,
        fullscreen_auto_hide: FullscreenAutoHide::AnyApp,
        ..AppConfig::default()
    };
    let mut session = NotchSession::start_with_config(
        config.clone(),
        FakePlatform::new(vec![
            macbook_notched(1, true),
            external_studio(2, 1512.0, false),
        ]),
    );

    // Music playing on Studio (desktop); MacBook has a full-screen video.
    session.dispatch(PlatformEvent::MediaPlaybackUpdated(playing_track(
        MediaProvider::AppleMusic,
        "am-movie",
    )));
    session.dispatch(PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
        "MACBOOK-NOTCH-UUID",
        &["com.apple.TV"],
    )]));
    assert_eq!(session.platform().overlay_display_id(), Some(2));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);

    // 1. Unplug Studio -> falls back to full-screen MacBook -> immediately auto-hides!
    session.dispatch(PlatformEvent::DisplaysChanged(vec![macbook_notched(
        1, true,
    )]));
    assert_eq!(session.platform().overlay_display_id(), Some(1));
    assert!(session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(!session.platform().overlay_visible());

    // 2. Dynamically changing config policy AnyApp -> Never immediately restores CompactPill.
    let never_cfg = AppConfig {
        fullscreen_auto_hide: FullscreenAutoHide::Never,
        ..config.clone()
    };
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(never_cfg)));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());

    // 3. Dynamically changing back to AnyApp auto-hides again; reconnecting Studio (non-fullscreen)
    //    restores overlay to Studio AND immediately restores CompactPill.
    session.dispatch(PlatformEvent::ConfigUpdated(Box::new(config)));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_notched(1, true),
        external_studio(55, 1512.0, false),
    ]));
    assert_eq!(session.platform().overlay_display_id(), Some(55));
    assert!(!session.machine().is_fullscreen_auto_hidden());
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(session.platform().overlay_visible());
}

#[test]
fn disconnecting_monitor_mid_hover_cancels_stale_hover_and_rearms_deep_dormant() {
    let config = AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: true,
        ..AppConfig::default()
    };
    let mut session = NotchSession::start_with_config(
        config,
        FakePlatform::new(vec![
            macbook_notched(1, true),
            external_studio(2, 1512.0, false),
        ]),
    );
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Begin hovering on Studio Display (arms HoverEnter, cancels DeepDormant).
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_some()
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_none()
    );

    // Studio Display disconnects mid-hover -> switches to MacBook, cancels stale HoverEnter,
    // clears hovered, and re-arms DeepDormant so WarmDormant never wedges without parking Metal!
    session.dispatch(PlatformEvent::DisplaysChanged(vec![macbook_notched(
        1, true,
    )]));
    assert_eq!(session.platform().overlay_display_id(), Some(1));
    assert!(!session.machine().is_hovered());
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::HoverEnter)
            .is_none()
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some(),
        "switching monitor mid-hover in WarmDormant must re-arm DeepDormant"
    );

    // DeepDormant fires cleanly and parks GPU on MacBook.
    let ev = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("re-armed DeepDormant timer");
    session.dispatch(ev);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert!(session.platform().gpu_parked());
}

#[test]
fn randomized_multimonitor_and_fullscreen_walk_preserves_dormancy_and_hover_invariants() {
    common::for_each_seed(0x5EED_1010_CAFE_BABE, walk_multimonitor_and_fullscreen);
}

fn walk_multimonitor_and_fullscreen(mut seed: u64) {
    let mut session = NotchSession::start_with_config(
        AppConfig {
            preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
            auto_switch_display: true,
            fullscreen_auto_hide: FullscreenAutoHide::AnyApp,
            ..AppConfig::default()
        },
        FakePlatform::new(vec![
            macbook_notched(1, true),
            external_studio(2, 1512.0, false),
        ]),
    );

    let mut next_u32 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed as u32) % 100
    };

    for step in 0..400u32 {
        let roll = next_u32();
        let event = match roll {
            0..=7 => PlatformEvent::DisplaysChanged(vec![macbook_notched(1, true)]),
            8..=15 => PlatformEvent::DisplaysChanged(vec![
                macbook_notched(1, true),
                external_studio(2 + (step % 5), 1512.0, false),
            ]),
            16..=21 => PlatformEvent::DisplaysChanged(vec![
                macbook_notched(1, true),
                external_dell(9, -1920.0),
            ]),
            22..=26 => PlatformEvent::ActiveDisplayChanged {
                display_uuid: match step % 3 {
                    0 => Some("MACBOOK-NOTCH-UUID".into()),
                    1 => Some("DELL-4K-UUID".into()),
                    _ => None,
                },
            },
            27..=34 => PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
                "MACBOOK-NOTCH-UUID",
                &["com.apple.Safari"],
            )]),
            35..=42 => PlatformEvent::FullscreenStateChanged(vec![fullscreen_on(
                "STUDIO-DISPLAY-UUID",
                &["com.spotify.client"],
            )]),
            43..=50 => PlatformEvent::FullscreenStateChanged(Vec::new()),
            51..=57 => PlatformEvent::MediaPlaybackUpdated(playing_track(
                if step.is_multiple_of(2) {
                    MediaProvider::Spotify
                } else {
                    MediaProvider::AppleMusic
                },
                "track-walk",
            )),
            58..=63 => PlatformEvent::MediaPlaybackCleared,
            64..=69 => PlatformEvent::PointerEnteredNotch,
            70..=75 => PlatformEvent::PointerLeftNotch,
            76..=79 => PlatformEvent::ToggleNotch,
            80..=83 => PlatformEvent::EscapePressed,
            84..=89 => {
                let mut cfg = session.machine().app_config().clone();
                cfg.auto_switch_display = step.is_multiple_of(2);
                cfg.fullscreen_auto_hide = match step % 3 {
                    0 => FullscreenAutoHide::Never,
                    1 => FullscreenAutoHide::NowPlayingOnly,
                    _ => FullscreenAutoHide::AnyApp,
                };
                PlatformEvent::ConfigUpdated(Box::new(cfg))
            }
            90..=94 => {
                if let Some(ev) = session.platform_mut().fire_timer(TimerKind::DeepDormant) {
                    ev
                } else {
                    continue;
                }
            }
            _ => {
                if let Some(ev) = session.platform_mut().fire_timer(TimerKind::HoverEnter) {
                    ev
                } else if let Some(ev) = session.platform_mut().fire_timer(TimerKind::HoverLeave) {
                    ev
                } else {
                    continue;
                }
            }
        };

        session.dispatch(event);

        // Strict invariants checked after EVERY transition:
        let m = session.machine();
        let p = session.platform();
        if m.is_display_suspended() {
            assert_eq!(m.phase(), NotchPhase::DeepDormant, "step {step}");
            assert!(p.gpu_parked(), "step {step}");
            assert!(!p.overlay_visible(), "step {step}");
            assert!(!p.passive_edge_monitor_enabled(), "step {step}");
            assert!(
                p.pending_timer(TimerKind::HoverEnter).is_none(),
                "step {step}"
            );
            assert!(
                p.pending_timer(TimerKind::HoverLeave).is_none(),
                "step {step}"
            );
            assert!(
                p.pending_timer(TimerKind::DeepDormant).is_none(),
                "step {step}"
            );
        } else {
            if m.is_fullscreen_auto_hidden() {
                assert_ne!(
                    m.phase(),
                    NotchPhase::CompactPill,
                    "step {step}: closed pill must never show while auto-hidden"
                );
            }
            match m.phase() {
                NotchPhase::WarmDormant => {
                    assert!(!p.overlay_visible(), "step {step}");
                    assert_eq!(p.overlay_input(), OverlayInputMode::None, "step {step}");
                    assert!(p.passive_edge_monitor_enabled(), "step {step}");
                    if !m.is_hovered() && !m.is_dragging() {
                        assert!(
                            p.pending_timer(TimerKind::DeepDormant).is_some(),
                            "step {step}: idle WarmDormant must always have DeepDormant armed"
                        );
                    }
                }
                NotchPhase::DeepDormant => {
                    assert!(
                        p.gpu_parked() || p.surface_warm(),
                        "step {step}: DeepDormant is parked unless a hover prewarmed the surface"
                    );
                    assert!(!p.overlay_visible(), "step {step}");
                    assert_eq!(p.overlay_input(), OverlayInputMode::None, "step {step}");
                    assert!(p.passive_edge_monitor_enabled(), "step {step}");
                }
                NotchPhase::CompactPill => {
                    assert!(m.should_show_compact_pill(), "step {step}");
                    assert!(p.overlay_visible(), "step {step}");
                    assert_eq!(
                        p.overlay_input(),
                        if m.is_pointer_inside() {
                            OverlayInputMode::Regions
                        } else {
                            OverlayInputMode::None
                        },
                        "step {step}"
                    );
                    assert!(p.passive_edge_monitor_enabled(), "step {step}");
                }
                NotchPhase::ExpandedNotch => {
                    assert!(p.overlay_visible(), "step {step}");
                    assert!(!p.passive_edge_monitor_enabled(), "step {step}");
                }
            }
        }
    }
}
