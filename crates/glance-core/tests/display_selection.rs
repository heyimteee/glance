//! Seam-2 domain tests for display selection and notch geometry boundaries.

use glance_core::config::FullscreenAutoHide;
use glance_core::display::{
    DisplayFullscreenState, DisplayGeometry, DisplaySelection, NotchDimensions, NotchGeometry,
    Rect, appkit_point_to_top_down, appkit_rect_to_top_down, resolve_target_display,
    should_auto_hide_for_fullscreen,
};

fn display(uuid: &str, id: u32, primary: bool, x: f32) -> DisplayGeometry {
    DisplayGeometry {
        uuid: uuid.into(),
        display_id: id,
        name: None,
        frame: Rect::new(x, 0.0, 1_512.0, 982.0),
        visible_frame: Rect::new(x, 38.0, 1_512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: primary,
    }
}

#[test]
fn display_selection_resolves_preferred_primary_fallback_and_suspension() {
    let primary = display("PRIMARY", 1, true, 0.0);
    let secondary = display("SECONDARY", 2, false, 1_512.0);
    let displays = vec![primary.clone(), secondary.clone()];

    let preferred = resolve_target_display(&displays, Some("secondary"), true, None);
    assert_eq!(preferred.display().map(|d| d.display_id), Some(2));
    assert!(!preferred.is_suspended());
    assert!(!preferred.is_fallback());

    let primary_selection = resolve_target_display(&displays, None, true, None);
    assert!(matches!(primary_selection, DisplaySelection::Primary(_)));
    assert_eq!(primary_selection.display().map(|d| d.display_id), Some(1));
    assert!(!primary_selection.is_fallback());

    let fallback = resolve_target_display(&displays, Some("gone"), true, Some("SECONDARY"));
    assert!(fallback.is_fallback());
    assert_eq!(fallback.display().map(|d| d.display_id), Some(2));
    let fallback_primary = resolve_target_display(&displays, Some("gone"), true, Some("gone"));
    assert_eq!(fallback_primary.display().map(|d| d.display_id), Some(1));

    let suspended = resolve_target_display(&displays, Some("gone"), false, None);
    assert!(suspended.is_suspended());
    assert!(suspended.display().is_none());
    assert!(resolve_target_display(&[], None, true, None).is_suspended());
    assert!(resolve_target_display(&[], Some("x"), false, Some("y")).is_suspended());
}

#[test]
fn geometry_helpers_clamp_and_center_without_touching_the_screen() {
    let primary = display("PRIMARY", 1, true, 0.0);
    let geometry = NotchGeometry::from_display(&primary);
    assert_eq!(geometry, NotchGeometry::macbook_pro_default());
    assert_eq!(NotchGeometry::default(), NotchGeometry::fallback());

    let silhouette = primary.top_edge_silhouette_rect();
    assert_eq!(
        silhouette.width, 214.0,
        "202 pt core plus two 6 pt shoulders"
    );
    assert_eq!(silhouette.x, (1_512.0 - 214.0) * 0.5);
    assert_eq!(silhouette.height, 38.0);
    let wake = primary.top_edge_wake_rect();
    assert_eq!(wake.width, 214.0 + 48.0);
    assert_eq!(wake.height, 38.0 + 8.0);
    let hysteresis = primary.top_edge_hysteresis_rect();
    assert!(hysteresis.width > wake.width);
    assert!(hysteresis.height > wake.height);
    assert!(wake.contains(silhouette.x + 1.0, 1.0));
    assert!(!wake.contains(silhouette.x - 100.0, 1.0));

    let pill = primary.compact_pill_rect(geometry);
    assert_eq!(pill.width, 460.0);
    assert_eq!(pill.height, 52.0);
    assert_eq!(pill.x, (1_512.0 - 460.0) * 0.5);

    let fallback = display("EXTERNAL", 9, true, 0.0);
    let mut external = fallback.clone();
    external.safe_area_top = 0.0;
    external.aux_top_left_width = 0.0;
    external.aux_top_right_width = 0.0;
    external.visible_frame.y = 0.0;
    assert_eq!(NotchGeometry::from_display(&external).width, 185.0);
    assert_eq!(NotchGeometry::from_display(&external).height, 32.0);
}

#[test]
fn compact_battery_pill_is_narrower_than_the_media_pill() {
    let geometry = NotchGeometry::macbook_pro_default();
    let media = NotchDimensions::compact_pill(geometry);
    let battery = NotchDimensions::compact_battery_pill(geometry);
    assert_eq!(media.total_width(), 460.0);
    assert_eq!(battery.total_width(), 408.0);
    assert_eq!(battery.height, 38.0);
    assert_eq!(
        NotchDimensions::compact_pill_canvas_size(),
        NotchDimensions::compact_battery_pill_canvas_size()
    );
    assert_eq!(NotchDimensions::overlay_canvas_size(), (680.0, 220.0));
    assert_eq!(NotchDimensions::warm_dormant_canvas_size(), (680.0, 44.0));
}

#[test]
fn appkit_conversions_and_fullscreen_policy_boundaries() {
    assert_eq!(
        appkit_point_to_top_down(1_000.0, 100.0, 900.0),
        (100.0, 100.0)
    );
    assert_eq!(
        appkit_rect_to_top_down(1_000.0, 10.0, 20.0, 30.0, 40.0),
        Rect::new(10.0, 940.0, 30.0, 40.0)
    );

    let states = vec![DisplayFullscreenState {
        display_uuid: "PRIMARY".into(),
        is_fullscreen: true,
        app_bundle_ids: vec!["com.apple.Safari".into()],
    }];
    assert!(should_auto_hide_for_fullscreen(
        FullscreenAutoHide::AnyApp,
        Some("PRIMARY"),
        &states,
        None
    ));
    assert!(!should_auto_hide_for_fullscreen(
        FullscreenAutoHide::AnyApp,
        Some("SECONDARY"),
        &states,
        None
    ));
    assert!(!should_auto_hide_for_fullscreen(
        FullscreenAutoHide::Never,
        Some("PRIMARY"),
        &states,
        None
    ));
    assert!(should_auto_hide_for_fullscreen(
        FullscreenAutoHide::NowPlayingOnly,
        Some("PRIMARY"),
        &states,
        Some("com.apple.Safari")
    ));
    assert!(!should_auto_hide_for_fullscreen(
        FullscreenAutoHide::NowPlayingOnly,
        Some("PRIMARY"),
        &states,
        Some("com.apple.Music")
    ));
    assert!(!should_auto_hide_for_fullscreen(
        FullscreenAutoHide::NowPlayingOnly,
        Some("PRIMARY"),
        &states,
        None
    ));
}
