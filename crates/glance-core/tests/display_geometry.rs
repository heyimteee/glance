use glance_core::config::CompactPillLayout;
use glance_core::display::{
    DisplayGeometry, NotchDimensions, NotchGeometry, Rect, SimulatedNotch,
    appkit_point_to_top_down, appkit_rect_to_top_down,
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
    assert_eq!(compact.total_width(), 460.0);
    assert_eq!(compact.core_width, 448.0);
    assert_eq!((compact.core_width - geom.width) * 0.5, 123.0);
    assert_eq!(compact.height, 38.0);
    assert_eq!(compact.top_corner_radius, 6.0);
    assert_eq!(compact.bottom_corner_radius, 14.0);
    // #53: every phase shares the expanded overlay width so the panel origin never moves;
    // only the height changes. The compact pill itself stays 460 pt wide.
    assert_eq!(NotchDimensions::warm_dormant_canvas_size(), (680.0, 44.0));
    assert_eq!(NotchDimensions::compact_pill_canvas_size(), (680.0, 52.0));
    assert_eq!(
        NotchDimensions::compact_battery_pill_canvas_size(),
        (680.0, 52.0)
    );
    assert_eq!(
        NotchDimensions::warm_dormant_canvas_size().0,
        NotchDimensions::OVERLAY_CANVAS_WIDTH
    );
    assert_eq!(
        NotchDimensions::compact_pill_canvas_size().0,
        NotchDimensions::OVERLAY_CANVAS_WIDTH
    );
    assert_eq!(NotchDimensions::compact_pill(geom).total_width(), 460.0);
}

#[test]
fn compact_pill_caps_at_the_retained_canvas_for_a_wider_hardware_notch() {
    let wide = NotchGeometry {
        width: 224.0,
        height: 38.0,
        has_hardware_notch: true,
        menu_bar_height: 38.0,
    };
    let compact = NotchDimensions::compact_pill(wide);
    assert_eq!(compact.total_width(), 460.0);
    assert_eq!(compact.core_width, 448.0);
    assert_eq!((compact.core_width - wide.width) * 0.5, 112.0);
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

    // Closed silhouette is 202 + 2 * 6 = 214 pt wide, centered at x = 756 -> [649, 863].
    let silhouette = macbook.top_edge_silhouette_rect();
    assert_eq!(silhouette, Rect::new(649.0, 0.0, 214.0, 38.0));

    // The passive wake band adds 48 pt of width and 8 pt of height around that silhouette.
    let wake = macbook.top_edge_wake_rect();
    assert_eq!(wake, Rect::new(625.0, 0.0, 262.0, 46.0));

    // The hysteresis exit is slightly larger than the entry band so a pointer already
    // inside survives small outward jitter at the entry boundary.
    let leave = macbook.top_edge_hysteresis_rect();
    assert_eq!(leave, Rect::new(619.0, 0.0, 274.0, 50.0));

    // AppKit cursor slammed to the very top edge (y == primary_height == 982.0) maps to y = 0.0.
    let (top_x, top_y) = appkit_point_to_top_down(982.0, 756.0, 982.0);
    assert_eq!((top_x, top_y), (756.0, 0.0));
    assert!(wake.contains(top_x, top_y));
    assert!(!wake.contains(624.0, 10.0));
    assert!(!wake.contains(888.0, 10.0));
    assert!(!wake.contains(756.0, 46.0));
    // 20 pt left of the silhouette is inside the wake band but outside the exit band.
    assert!(wake.contains(629.0, 10.0));
    assert!(!leave.contains(618.0, 10.0));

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
    // Silhouette 197 x 25 centered at 2792 -> [2693.5, 2890.5]; band 245 x 33.
    assert_eq!(
        external.top_edge_wake_rect(),
        Rect::new(2669.5, 0.0, 245.0, 33.0)
    );
    assert_eq!(
        external.top_edge_hysteresis_rect(),
        Rect::new(2663.5, 0.0, 257.0, 37.0)
    );
}

#[test]
fn compact_pill_focus_rect_covers_the_visible_pill_shape_but_not_the_canvas() {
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
    let notch = NotchGeometry::from_display(&macbook);
    let pill = macbook.compact_pill_rect(notch);

    // 460 pt wide, 52 pt tall, centered: [526, 986] x [0, 52].
    assert_eq!(pill, Rect::new(526.0, 0.0, 460.0, 52.0));
    // Both wings and the center are inside; the transparent 680 pt canvas is not.
    assert!(pill.contains(526.0, 26.0));
    assert!(pill.contains(756.0, 26.0));
    assert!(pill.contains(985.0, 51.0));
    assert!(!pill.contains(525.0, 26.0));
    assert!(!pill.contains(986.0, 26.0));
    assert!(!pill.contains(756.0, 52.0));
}

#[test]
fn compact_pill_layout_full_and_none_keep_the_shipped_460_pt_pill_and_minimal_is_tight() {
    let geom = NotchGeometry {
        width: 202.0,
        height: 38.0,
        has_hardware_notch: true,
        menu_bar_height: 38.0,
    };
    let full = NotchDimensions::compact_pill_for_layout(geom, CompactPillLayout::Full);
    assert_eq!(full, NotchDimensions::compact_pill(geom));
    assert_eq!(full.total_width(), 460.0);
    assert_eq!(
        NotchDimensions::compact_pill_for_layout(geom, CompactPillLayout::None),
        full,
        "None never enters the music phase; the shared canvas math stays full-sized"
    );

    let minimal = NotchDimensions::compact_pill_for_layout(geom, CompactPillLayout::Minimal);
    assert_eq!(
        minimal.core_width,
        geom.width + 2.0 * NotchDimensions::COMPACT_MINIMAL_WING_WIDTH
    );
    assert_eq!(
        (minimal.core_width - geom.width) * 0.5,
        NotchDimensions::COMPACT_MINIMAL_WING_WIDTH
    );
    assert_eq!(
        minimal.total_width(),
        geom.width + 2.0 * NotchDimensions::COMPACT_MINIMAL_WING_WIDTH + 12.0
    );
    assert!(minimal.total_width() < full.total_width());

    // A wider hardware notch still gets 48 pt of symmetric wing, and the cap keeps the pill
    // inside the retained canvas.
    let wide = NotchGeometry {
        width: 224.0,
        height: 38.0,
        has_hardware_notch: true,
        menu_bar_height: 38.0,
    };
    let wide_minimal = NotchDimensions::compact_pill_for_layout(wide, CompactPillLayout::Minimal);
    assert_eq!(
        (wide_minimal.core_width - wide.width) * 0.5,
        NotchDimensions::COMPACT_MINIMAL_WING_WIDTH
    );
}

fn virtual_stage_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "stage-virtual".into(),
        display_id: 7,
        name: Some(" (AirPlay)".into()),
        frame: Rect::new(0.0, 0.0, 1800.0, 1169.0),
        visible_frame: Rect::new(0.0, 30.0, 1800.0, 1139.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: true,
    }
}

#[test]
fn simulated_notch_parses_the_built_in_panel_metrics() {
    assert_eq!(
        SimulatedNotch::parse("38,790,790"),
        Some(SimulatedNotch {
            safe_area_top: 38.0,
            aux_top_left_width: 790.0,
            aux_top_right_width: 790.0
        })
    );
    assert_eq!(
        SimulatedNotch::parse(" 38 , 790 ,790 ").map(|s| s.safe_area_top),
        Some(38.0)
    );
    for bad in [
        "",
        "38",
        "38,790",
        "38,790,790,1",
        "0,790,790",
        "-38,790,790",
        "a,b,c",
        "NaN,790,790",
        "inf,790,790",
    ] {
        assert_eq!(SimulatedNotch::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn simulated_notch_on_a_virtual_display_resolves_the_real_panel_geometry() {
    let mut display = virtual_stage_display();
    let fallback = NotchGeometry::from_display(&display);
    assert!(!fallback.has_hardware_notch);
    assert_eq!(fallback.width, NotchGeometry::DEFAULT_FALLBACK_WIDTH);

    let Some(sim) = SimulatedNotch::parse("38,790,790") else {
        panic!("the built-in panel metrics must parse");
    };
    assert!(sim.apply(&mut display));
    let notch = NotchGeometry::from_display(&display);
    assert!(notch.has_hardware_notch);
    // 1800 - 790 - 790 + 4 pt bezel padding, exactly what the real 14" panel resolves to.
    assert_eq!(notch.width, 224.0);
    assert_eq!(notch.height, 38.0);
}

#[test]
fn simulated_notch_never_overrides_a_real_hardware_notch() {
    let mut real = virtual_stage_display();
    real.safe_area_top = 38.0;
    real.aux_top_left_width = 657.0;
    real.aux_top_right_width = 657.0;
    let Some(sim) = SimulatedNotch::parse("50,100,100") else {
        panic!("valid metrics must parse");
    };
    assert!(!sim.apply(&mut real));
    assert_eq!(real.safe_area_top, 38.0);
    assert_eq!(real.aux_top_left_width, 657.0);
}
