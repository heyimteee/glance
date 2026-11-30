//! Edge coverage for the headless Settings model: every getter, tab mapping, presentation
//! variant and unchanged-value no-op. Values come from the v1.3.0 copy/spec.

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::NotchPhase;
use glance_core::media_adapter::{MediaHelperInfo, MediaHelperStatus};
use glance_core::motion::MotionSpeedTier;
use glance_core::platform::SettingsTab;
use glance_core::settings::{
    CalendarCallToAction, SettingsModel, SettingsOpenMode, calendar_presentation,
    display_selection, media_helper_presentation, motion_presentation, tab_from_index, tab_header,
    tab_index,
};

fn display(uuid: &str, name: Option<&str>) -> DisplayGeometry {
    DisplayGeometry {
        uuid: uuid.into(),
        display_id: 1,
        name: name.map(str::to_owned),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 646.0,
        aux_top_right_width: 646.0,
        is_primary: true,
    }
}

#[test]
fn every_model_getter_and_tab_mapping_is_exercised() {
    let mut model = SettingsModel::default();
    assert_eq!(model.active_tab(), SettingsTab::General);
    assert!(!model.is_visible());
    assert_eq!(model.displays().len(), 0);
    assert_eq!(model.notch_phase(), NotchPhase::WarmDormant);
    assert_eq!(model.media_helper().status, MediaHelperStatus::Idle);
    assert_eq!(model.revision(), 0);
    assert!(!model.should_poll_telemetry());
    let before = model.revision();
    assert!(!model.sync_media_helper(MediaHelperInfo::idle()));
    assert_eq!(model.revision(), before);
    assert!(model.sync_media_helper(MediaHelperInfo::disabled()));
    assert_eq!(model.media_helper().status, MediaHelperStatus::Disabled);
    assert_eq!(model.config().hover_delay_ms, 100);
    assert!(!model.select_tab(SettingsTab::General));
    assert!(model.select_tab(SettingsTab::MemoryAndPerformance));
    assert!(model.set_visible(true));
    assert!(model.should_poll_telemetry());
    assert_eq!(tab_index(SettingsTab::General), 0);
    assert_eq!(tab_index(SettingsTab::MediaAndCalendar), 1);
    assert_eq!(tab_index(SettingsTab::MemoryAndPerformance), 2);
    assert_eq!(tab_from_index(0), Some(SettingsTab::General));
    assert_eq!(tab_from_index(1), Some(SettingsTab::MediaAndCalendar));
    assert_eq!(tab_from_index(2), Some(SettingsTab::MemoryAndPerformance));
    assert_eq!(tab_from_index(3), None);
    assert!(tab_header(SettingsTab::General).0 == "General");
    assert!(tab_header(SettingsTab::MediaAndCalendar).0 == "Media & Calendar");
    assert!(tab_header(SettingsTab::MemoryAndPerformance).0 == "Memory & Performance");
    assert!(!SettingsOpenMode::from_background(true).should_focus());
    assert!(SettingsOpenMode::from_background(false).should_focus());
}

#[test]
fn calendar_and_media_presentations_cover_every_state_and_tone() {
    let disabled = calendar_presentation(CalendarAuthStatus::Disabled);
    assert_eq!(disabled.status_label, "Unloaded");
    assert_eq!(disabled.call_to_action, CalendarCallToAction::Hidden);
    let asking = calendar_presentation(CalendarAuthStatus::NotDetermined);
    assert_eq!(asking.status_label, "Not Determined");
    assert_eq!(asking.call_to_action_label, "Request Access");
    let ok = calendar_presentation(CalendarAuthStatus::Authorized);
    assert_eq!(ok.status_label, "Authorized");
    assert_eq!(
        ok.call_to_action,
        CalendarCallToAction::ManageInSystemSettings
    );
    let denied = calendar_presentation(CalendarAuthStatus::Denied);
    assert_eq!(denied.status_label, "Denied");
    assert_eq!(
        denied.call_to_action,
        CalendarCallToAction::OpenPrivacySettings
    );

    for status in [
        MediaHelperStatus::Disabled,
        MediaHelperStatus::Idle,
        MediaHelperStatus::Starting,
        MediaHelperStatus::Probing,
        MediaHelperStatus::Unavailable,
    ] {
        let helper = MediaHelperInfo {
            status,
            ..MediaHelperInfo::idle()
        };
        let presentation = media_helper_presentation(&helper);
        assert!(!presentation.status_label.is_empty());
        assert!(presentation.detail.is_none());
    }
    let active = MediaHelperInfo::active(126 * 1024);
    let presentation = media_helper_presentation(&active);
    assert_eq!(presentation.status_label, "Active");
    assert!(presentation.detail.is_some());
    let active_unmeasured = MediaHelperInfo {
        memory_bytes: None,
        ..MediaHelperInfo::active(0)
    };
    assert!(
        media_helper_presentation(&active_unmeasured)
            .detail
            .is_some_and(|detail| detail.contains("measuring"))
    );
}

#[test]
fn display_selection_handles_unnamed_displays_and_case_insensitive_matches() {
    let mut model = SettingsModel::new(AppConfig {
        preferred_display_uuid: Some("uuid-studio-27".into()),
        ..AppConfig::default()
    });
    model.sync_from_notch(
        model.config().clone(),
        vec![
            display("UUID-MBP-14", Some("Built-in")),
            display("UUID-STUDIO-27", None),
        ],
        CalendarAuthStatus::Disabled,
        NotchPhase::CompactPill,
    );
    let selection = display_selection(&model);
    assert_eq!(selection.options.len(), 3);
    assert_eq!(selection.options[0].label, "Primary (Auto)");
    assert_eq!(selection.options[2].label, "Display");
    assert_eq!(selection.selected_index, 2);

    model.sync_from_notch(
        AppConfig {
            preferred_display_uuid: Some("MISSING".into()),
            ..model.config().clone()
        },
        model.displays().to_vec(),
        CalendarAuthStatus::Disabled,
        NotchPhase::CompactPill,
    );
    assert_eq!(display_selection(&model).selected_index, 0);
}

#[test]
fn motion_presentation_exposes_all_three_tiers_and_reduced_motion() {
    let mut model = SettingsModel::default();
    assert_eq!(motion_presentation(&model, false).speed_label, "1.0×");
    for (tier, label) in [
        (MotionSpeedTier::Calm, "0.5×"),
        (MotionSpeedTier::Balanced, "1.0×"),
        (MotionSpeedTier::Snappy, "2.0×"),
    ] {
        model.set_motion_speed_tier(tier);
        assert_eq!(motion_presentation(&model, false).speed_label, label);
    }
    let reduced = motion_presentation(&model, true);
    assert!(!reduced.caption.is_empty());
}

#[test]
fn unchanged_edits_are_no_ops_and_session_lifecycle_edges_are_covered() {
    let mut model = SettingsModel::default();
    assert!(!model.set_visible(false));
    assert!(!model.select_tab(SettingsTab::General));
    assert!(model.set_auto_switch_display(true).is_none());
    assert!(
        model
            .set_fullscreen_auto_hide(glance_core::config::FullscreenAutoHide::AnyApp)
            .is_none()
    );
    assert!(model.set_hover_delay_ms(100).is_none());
    assert!(model.set_motion_speed(1.0).is_none());
    assert!(model.set_deep_dormant_secs(60).is_none());
    assert!(model.set_exclude_from_capture(false).is_none());
    assert!(model.set_show_menu_bar_icon(true).is_none());
    assert!(model.set_universal_media_remote(true).is_none());
    assert!(model.set_calendar_enabled(false).is_none());
    assert!(model.request_calendar_access().is_some());
    assert!(model.request_calendar_access().is_some());
    let authorized = SettingsModel::new(AppConfig::default());
    let mut authorized = authorized;
    authorized.sync_from_notch(
        AppConfig::default(),
        Vec::new(),
        CalendarAuthStatus::Authorized,
        NotchPhase::WarmDormant,
    );
    assert!(authorized.request_calendar_access().is_none());
    assert!(!authorized.update_telemetry(authorized.telemetry().clone()));

    let mut session = glance_core::settings::SettingsSession::default();
    session.set_action_sink(std::sync::Arc::new(|_| {}));
    session.set_telemetry_sampler(std::sync::Arc::new(|phase, _seq| {
        glance_core::telemetry::MemoryTelemetry {
            phase,
            ..glance_core::telemetry::MemoryTelemetry::default()
        }
    }));
    session.set_light_sampler(std::sync::Arc::new(
        glance_core::settings::SettingsLightUsage::default,
    ));
    session.handle_visibility(false, 0.0);
    session.handle_visibility(true, 0.0);
    assert!(!session.refresh_telemetry());
    assert!(!session.trigger_force_deep_dormant(0.0));
    session.enable_auto_refresh(0.0);
    assert_eq!(session.next_deadline(), None);
    assert!(!session.select_tab(SettingsTab::General, 0.0));
    assert_eq!(session.memory_budget_ceiling_mb(), 55.0);
    let _ = session.memory_budget_ratio();
    let _ = session.memory_budget_health();
    let _ = session.unaccounted_delta_bytes();
    session.handle_close();
    session.model_mut().sync_from_notch(
        AppConfig::default(),
        Vec::new(),
        CalendarAuthStatus::Authorized,
        NotchPhase::WarmDormant,
    );
    assert!(!session.request_calendar_access());
    assert!(!session.set_exclude_from_capture(false));
    assert!(!session.set_show_menu_bar_icon(true));
    assert!(!session.set_universal_media_remote(true));
    assert!(!session.set_calendar_enabled(false));
    assert!(!session.set_deep_dormant_secs(60));
}

