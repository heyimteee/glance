use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::{AppConfig, CompactPillLayout, FullscreenAutoHide};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::NotchPhase;
use glance_core::motion::MotionSpeedTier;
use glance_core::platform::SettingsTab;
use glance_core::settings::{
    DEEP_DORMANT_SECS_MAX, DEEP_DORMANT_SECS_MIN, HOVER_DELAY_MS_MAX, HOVER_DELAY_MS_MIN,
    SettingsAction, SettingsModel,
};
use glance_core::telemetry::MemoryTelemetry;

fn sample_displays() -> Vec<DisplayGeometry> {
    vec![
        DisplayGeometry {
            uuid: "UUID-MBP-14".into(),
            display_id: 1,
            name: Some("Built-in Liquid Retina XDR".into()),
            frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
            visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
            scale: 2.0,
            safe_area_top: 38.0,
            aux_top_left_width: 646.0,
            aux_top_right_width: 646.0,
            is_primary: true,
        },
        DisplayGeometry {
            uuid: "UUID-STUDIO-27".into(),
            display_id: 2,
            name: Some("Studio Display".into()),
            frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
            visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
            scale: 2.0,
            safe_area_top: 0.0,
            aux_top_left_width: 0.0,
            aux_top_right_width: 0.0,
            is_primary: false,
        },
    ]
}

// REG-075, REG-135: see docs/regressions.md
#[test]
fn settings_model_only_polls_telemetry_when_visible_and_on_memory_tab() {
    let mut model = SettingsModel::new(AppConfig::default());
    assert!(!model.is_visible());
    assert_eq!(model.active_tab(), SettingsTab::General);
    assert!(!model.should_poll_telemetry());

    // Selecting Memory tab while still hidden must NOT poll.
    model.select_tab(SettingsTab::MemoryAndPerformance);
    assert!(!model.should_poll_telemetry());

    // Opening window on Memory tab enables polling.
    model.set_visible(true);
    assert!(model.should_poll_telemetry());

    // Switching away to General immediately disables polling.
    model.select_tab(SettingsTab::General);
    assert!(!model.should_poll_telemetry());

    // Switching to Media & Calendar also keeps polling disabled.
    model.select_tab(SettingsTab::MediaAndCalendar);
    assert!(!model.should_poll_telemetry());

    // Returning to Memory while visible re-enables polling.
    model.select_tab(SettingsTab::MemoryAndPerformance);
    assert!(model.should_poll_telemetry());

    // Closing/hiding immediately disables polling.
    model.set_visible(false);
    assert!(!model.should_poll_telemetry());
}

#[test]
fn general_settings_edits_mutate_config_clamp_bounds_and_emit_live_actions() {
    let mut model = SettingsModel::new(AppConfig::default());

    // Display picker selection
    let action = model.select_display(Some("UUID-STUDIO-27".into()));
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.preferred_display_uuid.as_deref() == Some("UUID-STUDIO-27"))
    );
    // Re-selecting same display is a no-op
    assert_eq!(model.select_display(Some("UUID-STUDIO-27".into())), None);
    // Switching back to Primary (Auto)
    let action = model.select_display(None);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.preferred_display_uuid.is_none())
    );

    // Auto-switch display toggle
    let action = model.set_auto_switch_display(false);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if !cfg.auto_switch_display)
    );
    assert_eq!(model.set_auto_switch_display(false), None);

    // Full-screen auto-hide 3-way segmented control
    let action = model.set_fullscreen_auto_hide(FullscreenAutoHide::NowPlayingOnly);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.fullscreen_auto_hide == FullscreenAutoHide::NowPlayingOnly)
    );
    let action = model.set_fullscreen_auto_hide(FullscreenAutoHide::Never);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.fullscreen_auto_hide == FullscreenAutoHide::Never)
    );
    assert_eq!(
        model.set_fullscreen_auto_hide(FullscreenAutoHide::Never),
        None
    );

    // Hover delay ms clamped to [0, 600]
    let action = model.set_hover_delay_ms(999);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.hover_delay_ms == HOVER_DELAY_MS_MAX)
    );
    let action = model.set_hover_delay_ms(0);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.hover_delay_ms == HOVER_DELAY_MS_MIN)
    );

    // Deep dormant timeout secs clamped to [15, 300]
    let action = model.set_deep_dormant_secs(5);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.deep_dormant_secs == DEEP_DORMANT_SECS_MIN)
    );
    let action = model.set_deep_dormant_secs(900);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.deep_dormant_secs == DEEP_DORMANT_SECS_MAX)
    );

    // Exclude from capture + Show menu bar icon
    let action = model.set_exclude_from_capture(true);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.exclude_from_capture)
    );
    let action = model.set_show_menu_bar_icon(false);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if !cfg.show_menu_bar_icon)
    );
}

#[test]
fn animation_speed_edits_clamp_and_stay_independent_of_hover_delay() {
    let mut model = SettingsModel::new(AppConfig::default());
    assert_eq!(model.config().motion_speed.get(), 1.0);
    assert_eq!(model.config().hover_delay_ms, 100);

    let action = model.set_motion_speed_tier(MotionSpeedTier::Snappy);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.motion_speed.get() == 2.0),
        "Snappy must persist 2.0x through ConfigChanged"
    );
    assert_eq!(model.config().hover_delay_ms, 100);
    assert_eq!(model.set_motion_speed(2.0), None, "same value is a no-op");

    let action = model.set_motion_speed(9.0);
    assert_eq!(action, None, "clamping to the current value emits nothing");
    let action = model.set_motion_speed(0.1);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.motion_speed.get() == 0.5),
        "out-of-range speeds clamp to Calm"
    );

    model.set_hover_delay_ms(250);
    assert_eq!(
        model.config().motion_speed.get(),
        0.5,
        "changing hover delay must not change animation speed"
    );
}

#[test]
fn media_and_calendar_edits_and_force_deep_dormant_emit_expected_actions() {
    let mut model = SettingsModel::new(AppConfig::default());

    let action = model.set_universal_media_remote(false);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if !cfg.universal_media_remote)
    );
    assert_eq!(
        model.media_helper().status,
        glance_core::media_adapter::MediaHelperStatus::Disabled
    );

    let action = model.set_universal_media_remote(true);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.universal_media_remote)
    );
    assert_eq!(
        model.media_helper().status,
        glance_core::media_adapter::MediaHelperStatus::Idle
    );

    let action = model.set_calendar_enabled(true);
    assert!(matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.calendar_enabled));
    assert_eq!(model.calendar_auth(), CalendarAuthStatus::NotDetermined);

    let action = model.request_calendar_access();
    assert_eq!(action, Some(SettingsAction::RequestCalendarAccess));

    let action = model.set_calendar_enabled(false);
    assert!(
        matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if !cfg.calendar_enabled)
    );
    assert_eq!(model.calendar_auth(), CalendarAuthStatus::Disabled);

    assert_eq!(model.force_deep_dormant(), SettingsAction::ForceDeepDormant);
}

#[test]
fn compact_pill_layout_edit_emits_the_persisted_config_and_is_a_no_op_when_unchanged() {
    let mut model = SettingsModel::new(AppConfig::default());
    assert_eq!(model.config().compact_pill_layout, CompactPillLayout::Full);

    for layout in [
        CompactPillLayout::Minimal,
        CompactPillLayout::None,
        CompactPillLayout::Full,
    ] {
        let action = model.set_compact_pill_layout(layout);
        assert!(
            matches!(action, Some(SettingsAction::ConfigChanged(ref cfg)) if cfg.compact_pill_layout == layout),
            "selecting {layout:?} must persist it"
        );
        assert_eq!(model.config().compact_pill_layout, layout);
        assert_eq!(
            model.set_compact_pill_layout(layout),
            None,
            "the same layout is a no-op"
        );
    }
}

#[test]
fn sync_from_notch_and_telemetry_updates_increment_revision_only_on_change() {
    let mut model = SettingsModel::new(AppConfig::default());
    let rev0 = model.revision();
    let displays = sample_displays();

    model.sync_from_notch(
        AppConfig::default(),
        displays.clone(),
        CalendarAuthStatus::Authorized,
        NotchPhase::CompactPill,
    );
    let rev1 = model.revision();
    assert!(rev1 > rev0);
    assert_eq!(model.displays().len(), 2);
    assert_eq!(model.calendar_auth(), CalendarAuthStatus::Authorized);
    assert_eq!(model.notch_phase(), NotchPhase::CompactPill);

    // Identical sync does not bump revision.
    model.sync_from_notch(
        AppConfig::default(),
        displays,
        CalendarAuthStatus::Authorized,
        NotchPhase::CompactPill,
    );
    assert_eq!(model.revision(), rev1);

    let sample = MemoryTelemetry {
        footprint_bytes: 16 * 1024 * 1024,
        phase: NotchPhase::WarmDormant,
        sample_seq: 1,
        ..MemoryTelemetry::default()
    };
    model.update_telemetry(sample.clone());
    assert!(model.revision() > rev1);
    // The live phase comes from `sync_from_notch`; a telemetry sample only carries memory
    // evidence and must not relabel the notch (a Preview sample can land after collapse).
    assert_eq!(model.notch_phase(), NotchPhase::CompactPill);
    let mut expected = sample;
    expected.phase = NotchPhase::CompactPill;
    assert_eq!(model.telemetry(), &expected);
}

#[test]
fn settings_open_mode_exposes_focus_versus_background_without_a_gate() {
    use glance_core::settings::SettingsOpenMode;

    assert_eq!(
        SettingsOpenMode::from_background(false),
        SettingsOpenMode::Focused
    );
    assert!(SettingsOpenMode::from_background(false).should_focus());

    assert_eq!(
        SettingsOpenMode::from_background(true),
        SettingsOpenMode::Background
    );
    assert!(
        !SettingsOpenMode::from_background(true).should_focus(),
        "a background/gate open shows the window without activating Glance"
    );
}
