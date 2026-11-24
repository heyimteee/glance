use glance_core::display::{
    DisplayGeometry, NotchDimensions, NotchGeometry, Rect, appkit_point_to_top_down,
    appkit_rect_to_top_down,
};

#[test]
fn detects_hardware_notch_width_and_height_from_macbook_screen_metrics() {
    let macbook = DisplayGeometry {
        uuid: "37D8832A-2D66-02CA-B9F7-8F30A301B230".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    };

    let notch = NotchGeometry::from_display(&macbook);

    assert!(notch.has_hardware_notch);
    assert_eq!(notch.width, 202.0);
    assert_eq!(notch.height, 38.0);
    assert_eq!(notch.menu_bar_height, 38.0);
}

#[test]
fn falls_back_to_default_width_and_menu_bar_height_on_non_notched_display() {
    let external = DisplayGeometry {
        uuid: "EXTERNAL-DISPLAY-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    };

    let notch = NotchGeometry::from_display(&external);

    assert!(!notch.has_hardware_notch);
    assert_eq!(notch.width, 185.0);
    assert_eq!(notch.height, 25.0);
    assert_eq!(notch.menu_bar_height, 25.0);
}

#[test]
fn falls_back_to_default_height_when_non_notched_menu_bar_is_hidden() {
    let hidden_bar = DisplayGeometry {
        uuid: "HIDDEN-BAR-UUID".into(),
        display_id: 3,
        name: None,
        frame: Rect::new(0.0, 0.0, 1920.0, 1080.0),
        visible_frame: Rect::new(0.0, 0.0, 1920.0, 1080.0),
        scale: 1.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: true,
    };

    let notch = NotchGeometry::from_display(&hidden_bar);

    assert!(!notch.has_hardware_notch);
    assert_eq!(notch.width, 185.0);
    assert_eq!(notch.height, 32.0);
    assert_eq!(notch.menu_bar_height, 0.0);
}

#[test]
fn converts_appkit_bottom_up_rects_to_top_down_preserving_menu_bar_height_across_monitors() {
    let primary_h = 982.0;

    let secondary_frame = appkit_rect_to_top_down(primary_h, 0.0, 982.0, 2560.0, 1440.0);
    let secondary_visible = appkit_rect_to_top_down(primary_h, 0.0, 982.0, 2560.0, 1415.0);

    assert_eq!(secondary_frame, Rect::new(0.0, -1440.0, 2560.0, 1440.0));
    assert_eq!(secondary_visible, Rect::new(0.0, -1415.0, 2560.0, 1415.0));

    let display = DisplayGeometry {
        uuid: "ABOVE-PRIMARY".into(),
        display_id: 4,
        name: None,
        frame: secondary_frame,
        visible_frame: secondary_visible,
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    };
    let notch = NotchGeometry::from_display(&display);
    assert_eq!(notch.menu_bar_height, 25.0);
    assert_eq!(notch.height, 25.0);
}

#[test]
fn computes_closed_and_expanded_concave_notch_dimensions_and_hit_rects() {
    let geom = NotchGeometry {
        width: 202.0,
        height: 38.0,
        has_hardware_notch: true,
        menu_bar_height: 38.0,
    };

    let closed = NotchDimensions::closed(geom);
    assert_eq!(closed.core_width, 202.0);
    assert_eq!(closed.height, 38.0);
    assert_eq!(closed.top_corner_radius, 6.0);
    assert_eq!(closed.bottom_corner_radius, 14.0);
    assert_eq!(closed.total_width(), 214.0);
    assert_eq!(
        closed.hit_rect_in_canvas(NotchDimensions::OVERLAY_CANVAS_WIDTH),
        Rect::new(233.0, 0.0, 214.0, 38.0)
    );

    let expanded = NotchDimensions::expanded();
    assert_eq!(expanded.core_width, 602.0);
    assert_eq!(expanded.height, 190.0);
    assert_eq!(expanded.top_corner_radius, 19.0);
    assert_eq!(expanded.bottom_corner_radius, 24.0);
    assert_eq!(expanded.total_width(), 640.0);
    assert_eq!(
        expanded.hit_rect_in_canvas(NotchDimensions::OVERLAY_CANVAS_WIDTH),
        Rect::new(20.0, 0.0, 640.0, 190.0)
    );

    let compact = NotchDimensions::compact_pill(geom);
    assert_eq!(compact.total_width(), 320.0);
    assert_eq!(compact.height, 38.0);
    assert_eq!(compact.top_corner_radius, 6.0);
    assert_eq!(compact.bottom_corner_radius, 14.0);
    assert_eq!(NotchDimensions::warm_dormant_canvas_size(), (260.0, 44.0));
    assert_eq!(NotchDimensions::compact_pill_canvas_size(), (360.0, 52.0));
}

#[test]
fn computes_top_edge_wake_rect_centered_on_notch_and_matches_top_screen_pixel() {
    let macbook = DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    };

    // Total closed width = 202 + 2 * 6 = 214 pt, centered at x = 756 -> [649, 863], y = [0, 38].
    let wake = macbook.top_edge_wake_rect();
    assert_eq!(wake, Rect::new(649.0, 0.0, 214.0, 38.0));

    // AppKit cursor slammed to the very top edge (y == primary_height == 982.0) maps to y = 0.0.
    let (top_x, top_y) = appkit_point_to_top_down(982.0, 756.0, 982.0);
    assert_eq!((top_x, top_y), (756.0, 0.0));
    assert!(wake.contains(top_x, top_y));
    assert!(!wake.contains(648.0, 10.0));
    assert!(!wake.contains(863.0, 10.0));
    assert!(!wake.contains(756.0, 38.0));

    // Secondary monitor positioned to the right (x = 1512, non-notched 2560x1440, 25pt menu bar).
    let external = DisplayGeometry {
        uuid: "EXTERNAL-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    };
    // Total closed width = 185 + 12 = 197 pt, centered at 1512 + 1280 = 2792 -> x = 2693.5, h = 25.
    let ext_wake = external.top_edge_wake_rect();
    assert_eq!(ext_wake, Rect::new(2693.5, 0.0, 197.0, 25.0));
}
