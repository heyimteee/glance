use glance_core::display::Rect;
use glance_core::drop::{DropLayout, DropZone};
use glance_macos::drop::{
    accepts_drop_payload, canvas_point, expanded_layout, shell_rect, target_at_view_point,
};

const EPS: f32 = 0.01;

#[test]
fn dormant_compact_and_expanded_panel_points_map_into_the_same_expanded_canvas() {
    let layout = DropLayout::default();

    // #53: every phase uses the same 680 pt panel, so a point maps identically after a resize.
    let (x, y) = canvas_point(340.0, 20.0, 680.0, 44.0, true, &layout);
    assert!((x - 340.0).abs() <= EPS);
    assert!((y - 20.0).abs() <= EPS);

    // The half-width compensation remains generic for any narrower legacy panel.
    let (x, y) = canvas_point(130.0, 20.0, 260.0, 44.0, true, &layout);
    assert!((x - 340.0).abs() <= EPS);
    assert!((y - 20.0).abs() <= EPS);

    // Once expanded, the same screen point stays at the same canvas X.
    let (x, y) = canvas_point(340.0, 20.0, 680.0, 220.0, true, &layout);
    assert!((x - 340.0).abs() <= EPS);
    assert!((y - 20.0).abs() <= EPS);
}

#[test]
fn appkit_view_points_route_to_the_shared_zones_in_both_flip_directions() {
    let layout = DropLayout::default();
    assert_rect_eq(shell_rect(&layout), Rect::new(20.0, 0.0, 640.0, 190.0));
    assert_eq!(expanded_layout(), layout);

    assert_eq!(
        target_at_view_point(&layout, 280.0, 115.0, 680.0, 220.0, true).zone,
        Some(DropZone::Shelf)
    );
    assert_eq!(
        target_at_view_point(&layout, 134.0, 115.0, 680.0, 220.0, true).zone,
        Some(DropZone::AirDrop)
    );
    assert_eq!(
        target_at_view_point(&layout, 217.0, 115.0, 680.0, 220.0, true).zone,
        None,
        "the gap between the AirDrop column and the tray is neutral"
    );
    assert_eq!(
        target_at_view_point(&layout, 340.0, 30.0, 680.0, 220.0, true).zone,
        None
    );

    // A standard bottom-up NSView reports y from the bottom edge.
    assert_eq!(
        target_at_view_point(&layout, 280.0, 105.0, 680.0, 220.0, false).zone,
        Some(DropZone::Shelf)
    );

    // Canvas margins outside the shell are not drop destinations.
    let outside = target_at_view_point(&layout, 5.0, 115.0, 680.0, 220.0, true);
    assert!(!outside.active);
    assert_eq!(outside.zone, None);
}

#[test]
fn airdrop_drop_anchor_maps_into_the_airdrop_zone_on_the_visible_overlay() {
    let layout = DropLayout::default();
    let zone = layout.airdrop;
    let anchor = (zone.x + zone.width * 0.5, zone.y + zone.height * 0.5);

    // The core's drop anchor is inside the AirDrop column and remains there after AppKit
    // converts it to a top-down point in the expanded overlay view.
    assert_eq!(
        target_at_view_point(&layout, anchor.0, anchor.1, 680.0, 220.0, true).zone,
        Some(DropZone::AirDrop)
    );
    let (x, y, w, h, prefer_max_y) =
        glance_macos::airdrop::anchor_rect_in_view(Some(anchor), (680.0, 220.0), true);
    assert!(prefer_max_y, "a flipped overlay opens the sheet downward");
    assert!(w >= 1.0 && h >= 1.0);
    assert_eq!(
        target_at_view_point(&layout, x as f32, y as f32, 680.0, 220.0, true).zone,
        Some(DropZone::AirDrop),
        "anchored picker rect must remain inside the AirDrop zone"
    );
}

#[test]
fn file_urls_promises_and_images_are_accepted_but_text_drags_are_not() {
    assert!(accepts_drop_payload(&["public.file-url".into()]));
    assert!(accepts_drop_payload(&[
        "public.utf8-plain-text".into(),
        "NSFilenamesPboardType".into()
    ]));
    assert!(accepts_drop_payload(&[
        "com.apple.pasteboard.promised-file-content-type".into(),
        "public.utf8-plain-text".into()
    ]));
    assert!(accepts_drop_payload(&["public.png".into()]));
    assert!(accepts_drop_payload(&["public.tiff".into()]));
    assert!(!accepts_drop_payload(&["public.utf8-plain-text".into()]));
    assert!(!accepts_drop_payload(&["public.url".into()]));
    assert!(!accepts_drop_payload(&[]));
}

fn assert_rect_eq(actual: Rect, expected: Rect) {
    for (a, e) in [
        (actual.x, expected.x),
        (actual.y, expected.y),
        (actual.width, expected.width),
        (actual.height, expected.height),
    ] {
        assert!(
            (a - e).abs() <= EPS,
            "actual={actual:?} expected={expected:?}"
        );
    }
}
