//! The Settings geometry completeness check, driven as the product and harness will call it.

use glance_core::display::Rect;
use glance_core::platform::SettingsTab;
use glance_core::settings_geometry::{
    GeometryViolationKind, SettingsControlGeometry, SettingsGeometry, SettingsLayoutMode,
    SettingsPageGeometry, SettingsRowGeometry, check, page_layout_metrics,
};

/// The General page at the default 720x500 window, shaped like the healthy certified build: a
/// 450 pt document whose content is 559 pt inside a 444 pt clip starting 16 pt above the bottom.
fn general_page() -> SettingsPageGeometry {
    let rows = [
        ("page-header", 0.0, 96.0),
        ("section-display", 104.0, 18.0),
        ("card-display", 128.0, 148.0),
        ("section-timing", 281.0, 18.0),
        ("card-timing", 305.0, 126.0),
        ("section-privacy", 436.0, 18.0),
        ("card-privacy", 460.0, 99.0),
    ];
    let controls = [
        ("display", 140.0),
        ("auto-switch", 180.0),
        ("fullscreen", 210.0),
        ("hover-dec", 330.0),
        ("hover-slider", 350.0),
        ("hover-inc", 370.0),
        ("dormant-timeout", 390.0),
        ("motion-speed", 330.0),
        ("motion-preview", 360.0),
        ("exclude-capture", 480.0),
        ("menu-bar-icon", 510.0),
    ];
    SettingsPageGeometry {
        tab: SettingsTab::General,
        laid_out: true,
        scroll: Rect::new(24.0, 16.0, 450.0, 444.0),
        document: Rect::new(0.0, 0.0, 450.0, 559.0),
        content_height: 559.0,
        clip_height: 444.0,
        rows: rows
            .iter()
            .map(|(id, y, height)| SettingsRowGeometry {
                id: (*id).to_owned(),
                frame: Rect::new(0.0, *y, 450.0, *height),
                hidden: false,
                alpha: 1.0,
            })
            .collect(),
        expected_rows: rows.iter().map(|(id, _, _)| (*id).to_owned()).collect(),
        controls: controls
            .iter()
            .map(|(id, y)| SettingsControlGeometry {
                id: (*id).to_owned(),
                frame: Rect::new(0.0, *y, 160.0, 20.0),
                hidden: false,
                alpha: 1.0,
                enabled: true,
            })
            .collect(),
        expected_controls: controls.iter().map(|(id, _)| (*id).to_owned()).collect(),
    }
}

fn geometry() -> SettingsGeometry {
    SettingsGeometry {
        active: SettingsTab::General,
        dark: false,
        window: Rect::new(0.0, 0.0, 720.0, 500.0),
        content: Rect::new(0.0, 0.0, 720.0, 500.0),
        detail: Rect::new(222.0, 0.0, 498.0, 500.0),
        scroll: Rect::new(24.0, 16.0, 450.0, 444.0),
        expected_scroll: Rect::new(24.0, 16.0, 450.0, 444.0),
        pages: vec![general_page()],
    }
}

#[test]
fn a_complete_general_page_passes() {
    let verdict = check(&geometry());
    assert!(
        verdict.is_ok(),
        "expected no violations, got {}",
        verdict.summary()
    );
}

// REG-T91-1: see docs/regressions.md
#[test]
fn a_short_active_scroll_fails_the_verdict_and_names_the_page_and_both_rects() {
    let mut geometry = geometry();
    // The field values observed in a normal hidden-tier open: the active scroll was copied at
    // y=175 with height 285 instead of the pane rect y=16 with height 444.
    geometry.scroll = Rect::new(24.0, 175.0, 450.0, 285.0);
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "scroll-frame");
    assert_eq!(verdict.violations[0].tab, SettingsTab::General);
    assert_eq!(verdict.violations[0].row, None);
    let detail = &verdict.violations[0].detail;
    assert!(
        detail.contains("scroll=24.0,175.0 450.0x285.0"),
        "detail names the measured scroll: {detail}"
    );
    assert!(
        detail.contains("expected=24.0,16.0 450.0x444.0"),
        "detail names the pane rect: {detail}"
    );
}

// REG-T91-1: see docs/regressions.md
#[test]
fn a_scroll_within_one_point_of_the_pane_rect_passes() {
    let mut geometry = geometry();
    geometry.scroll = Rect::new(24.6, 16.6, 449.4, 443.4);
    assert!(
        check(&geometry).is_ok(),
        "a sub-point frame difference is the same rectangle"
    );
    geometry.scroll = Rect::new(24.0, 174.0, 450.0, 444.0);
    assert_eq!(
        check(&geometry).summary(),
        "scroll-frame",
        "a 159 pt offset is a real blank band"
    );
}

// REG-T91-1: see docs/regressions.md
#[test]
fn a_hidden_row_fails_the_verdict_and_names_the_row() {
    let mut geometry = geometry();
    geometry.pages[0].rows[4].hidden = true;
    let verdict = check(&geometry);
    assert!(!verdict.is_ok());
    assert_eq!(verdict.summary(), "card-timing:hidden");
    assert_eq!(verdict.violations[0].kind, GeometryViolationKind::Hidden);
    assert_eq!(verdict.violations[0].tab, SettingsTab::General);
}

// REG-T91-1: see docs/regressions.md
#[test]
fn a_missing_row_fails_the_verdict_and_names_the_row() {
    let mut geometry = geometry();
    geometry.pages[0].rows.remove(4);
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "card-timing:missing");
}

#[test]
fn a_zero_sized_row_fails_the_verdict_and_names_the_row() {
    let mut geometry = geometry();
    geometry.pages[0].rows[2].frame.height = 0.0;
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "card-display:empty-frame");
}

#[test]
fn a_row_past_the_document_fails_the_verdict_and_names_the_row() {
    let mut geometry = geometry();
    geometry.pages[0].rows[6].frame.y = 500.0;
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "card-privacy:outside-document");
}

#[test]
fn a_transparent_row_fails_the_verdict_and_names_the_row() {
    let mut geometry = geometry();
    geometry.pages[0].rows[1].alpha = 0.0;
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "section-display:transparent");
}

// REG-T91-1: see docs/regressions.md
#[test]
fn a_document_height_that_disagrees_with_the_content_fails_the_verdict() {
    let mut geometry = geometry();
    geometry.pages[0].content_height = 600.0;
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "document-height");
}

#[test]
fn a_row_outside_the_page_roster_is_reported() {
    let mut geometry = geometry();
    geometry.pages[0].expected_rows.pop();
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "card-privacy:unexpected");
}

// REG-T104-2: see docs/regressions.md
#[test]
fn a_missing_control_fails_the_verdict_and_names_it() {
    let mut geometry = geometry();
    geometry.pages[0]
        .controls
        .retain(|control| control.id != "motion-speed");
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "motion-speed:missing");
    assert_eq!(verdict.violations[0].kind, GeometryViolationKind::Missing);
    assert_eq!(verdict.violations[0].tab, SettingsTab::General);
}

// REG-T104-2: see docs/regressions.md
#[test]
fn a_control_pushed_past_the_document_fails_and_names_it() {
    let mut geometry = geometry();
    let document_height = geometry.pages[0].document.height;
    geometry.pages[0]
        .controls
        .iter_mut()
        .find(|control| control.id == "motion-speed")
        .expect("motion-speed is in the fixture")
        .frame
        .y = document_height + 20.0;
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "motion-speed:outside-document");
    assert_eq!(
        verdict.violations[0].kind,
        GeometryViolationKind::OutsideDocument
    );
    assert_eq!(verdict.violations[0].tab, SettingsTab::General);
}

#[test]
fn an_inactive_page_is_checked_for_its_roster_only() {
    let mut inactive = general_page();
    inactive.tab = SettingsTab::MediaAndCalendar;
    inactive.laid_out = false;
    inactive.document = Rect::new(0.0, 0.0, 0.0, 0.0);
    for row in &mut inactive.rows {
        row.frame = Rect::new(0.0, 0.0, 0.0, 0.0);
        row.hidden = true;
        row.alpha = 0.0;
    }
    let mut geometry = geometry();
    geometry.pages.push(inactive);
    assert!(
        check(&geometry).is_ok(),
        "an unbuilt inactive page is not a visible defect"
    );
    geometry.pages[1].rows.remove(0);
    assert_eq!(check(&geometry).summary(), "page-header:missing");
}

// REG-T146-1: see docs/regressions.md
/// A page built after show is laid out in its own build turn. If its scroll never received the
/// pane rect at install it stays zero-sized, and the first switch lays the whole page out on the
/// click (the hidden tier measures that as handler time), so a laid-out page that is not the
/// active one must already fill the same pane rectangle as the visible page.
#[test]
fn a_laid_out_inactive_page_must_fill_the_pane_rect() {
    let mut inactive = general_page();
    inactive.tab = SettingsTab::MediaAndCalendar;
    inactive.scroll = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut geometry = geometry();
    geometry.pages.push(inactive);
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "scroll-frame");
    assert_eq!(verdict.violations[0].tab, SettingsTab::MediaAndCalendar);
    let detail = &verdict.violations[0].detail;
    assert!(
        detail.contains("scroll=0.0,0.0 0.0x0.0"),
        "detail names the measured scroll: {detail}"
    );
    assert!(
        detail.contains("expected=24.0,16.0 450.0x444.0"),
        "detail names the pane rect: {detail}"
    );
    geometry.pages[1].scroll = Rect::new(24.0, 16.0, 450.0, 444.0);
    assert!(
        check(&geometry).is_ok(),
        "a built page at the pane rect is the one-owner shape"
    );
}

#[test]
fn the_trace_record_carries_every_audit_field() {
    let mut geometry = geometry();
    geometry.pages[0].rows[0].hidden = true;
    let verdict = check(&geometry);
    let fields = geometry.trace_fields();
    let keys: Vec<&str> = fields.iter().map(|(key, _)| *key).collect();
    for expected in [
        "active",
        "window",
        "content",
        "detail",
        "scroll",
        "scroll_expected",
        "page",
        "row",
        "control",
    ] {
        assert!(
            keys.contains(&expected),
            "trace record is missing {expected}: {keys:?}"
        );
    }
    let page = fields
        .iter()
        .find(|(key, _)| *key == "page")
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    for expected in [
        "general",
        "laid_out=true",
        "scroll=24.0,16.0 450.0x444.0",
        "doc=450.0x559.0",
        "content_h=559.0",
        "clip_h=444.0",
        "rows=7/7",
        "controls=11/11",
    ] {
        assert!(
            page.contains(expected),
            "page field {page:?} is missing {expected}"
        );
    }
    let rows: Vec<&str> = fields
        .iter()
        .filter(|(key, _)| *key == "row")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(rows.len(), 7);
    assert!(rows[0].contains("general:page-header"));
    assert!(rows[0].contains("0.0,0.0 450.0x96.0"));
    assert!(rows[0].contains("hidden=true"));
    let controls: Vec<&str> = fields
        .iter()
        .filter(|(key, _)| *key == "control")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(controls.len(), 11);
    assert!(controls[0].contains("general:display"));
    assert!(controls[0].contains("160.0x20.0"));
    assert!(controls[0].contains("enabled=true"));
    assert!(verdict.summary().contains("page-header:hidden"));
}

// REG-T106-1: see docs/regressions.md
/// The pane rectangle is derived, not copied: the detail panel inset 24 pt on the sides, and
/// the content layout guide inset 8 pt at the top and 16 pt at the bottom. The default 720x500
/// window (a 468 pt content layout guide) gives the certified 24,16 450x444 pane.
#[test]
fn pane_rect_is_the_detail_inset_by_the_page_padding() {
    use glance_core::settings_geometry::pane_rect;

    let pane = pane_rect(
        Rect::new(222.0, 0.0, 498.0, 500.0),
        Rect::new(0.0, 0.0, 720.0, 468.0),
    );
    assert_eq!(pane, Rect::new(24.0, 16.0, 450.0, 444.0));
}

/// The same rule after a resize: a 860x620 window has a 588 pt content layout guide, and the
/// pane grows with it. One rule, every size; no frame is carried over from the old size.
// REG-T106-1: see docs/regressions.md
#[test]
fn pane_rect_follows_a_resized_window() {
    use glance_core::settings_geometry::pane_rect;

    let pane = pane_rect(
        Rect::new(222.0, 0.0, 638.0, 620.0),
        Rect::new(0.0, 0.0, 860.0, 588.0),
    );
    assert_eq!(pane, Rect::new(24.0, 16.0, 590.0, 564.0));
}

/// A window caught mid-fit derives a short pane from the same rule. That is the value the old
/// build copied once (24,175 450x59); deriving it again after the pin is what makes it right.
// REG-T106-1: see docs/regressions.md
#[test]
fn pane_rect_names_the_mid_fit_pane_the_stale_copy_used() {
    use glance_core::settings_geometry::pane_rect;

    let pane = pane_rect(
        Rect::new(222.0, 0.0, 498.0, 500.0),
        Rect::new(0.0, 0.0, 720.0, 83.0),
    );
    assert_eq!(pane, Rect::new(24.0, 16.0, 450.0, 59.0));
}

/// Both rects are in the same coordinate space (window base coordinates); a detail panel that
/// does not start at the window origin has the guide's origin subtracted, because the result is
/// the pane rect inside the detail panel.
// REG-T106-1: see docs/regressions.md
#[test]
fn pane_rect_subtracts_the_detail_origin() {
    use glance_core::settings_geometry::pane_rect;

    let pane = pane_rect(
        Rect::new(222.0, 10.0, 498.0, 490.0),
        Rect::new(0.0, 0.0, 720.0, 468.0),
    );
    assert_eq!(pane, Rect::new(24.0, 6.0, 450.0, 444.0));
}

// ---------------------------------------------------------------------------------------------
// Responsive page layout: one column below 920 pt of detail width, two columns at and above it.

/// Every normal window keeps the existing one-column 760 pt page. 498 pt is the default
/// 720x620 window's detail width and 678 pt is the 900x700 test window's (both minus the 222 pt
/// sidebar); neither may ever take the two-column branch.
#[test]
fn the_default_and_900_point_windows_keep_the_single_column_page() {
    for detail_width in [498.0, 678.0] {
        assert_eq!(
            page_layout_metrics(detail_width),
            SettingsLayoutMode::SingleColumn { max_width: 760.0 },
            "detail width {detail_width} must not change the default page"
        );
    }
    for detail_width in [0.0, 1.0, 200.0, 498.5, 678.25, 919.0, 919.99] {
        let mode = page_layout_metrics(detail_width);
        assert!(!mode.is_two_column(), "width {detail_width} is two-column");
        assert_eq!(mode.max_width(), 760.0);
        assert_eq!(mode.column_gap(), 0.0);
    }
}

#[test]
fn at_920_points_of_detail_width_the_page_switches_to_two_columns() {
    for detail_width in [920.0, 920.5, 1170.0, 1440.0, 3000.0] {
        assert_eq!(
            page_layout_metrics(detail_width),
            SettingsLayoutMode::TwoColumn {
                max_width: 1180.0,
                column_gap: 24.0
            },
            "detail width {detail_width} must use the wide page"
        );
    }
    let mode = page_layout_metrics(1170.0);
    assert!(mode.is_two_column());
    assert_eq!(mode.max_width(), 1180.0);
    assert_eq!(mode.column_gap(), 24.0);
}

/// The wide metrics are one geometry: two equal columns and the 24 pt gap fill the 1180 pt
/// container exactly, and every card in both columns stays inside the document.
#[test]
fn a_two_column_general_page_passes_the_completeness_check() {
    let verdict = check(&two_column_geometry());
    assert!(
        verdict.is_ok(),
        "expected no violations, got {}",
        verdict.summary()
    );
}

#[test]
fn a_two_column_card_past_the_document_is_named() {
    let mut geometry = two_column_geometry();
    let card = geometry.pages[0]
        .rows
        .iter_mut()
        .find(|row| row.id == "card-privacy")
        .expect("card-privacy is in the fixture");
    // The right column starts at 597 pt. Pushing it to 700 leaves its right edge past 1170.
    card.frame.x = 700.0;
    let verdict = check(&geometry);
    assert_eq!(verdict.summary(), "card-privacy:outside-document");
}

/// Two columns make the document height the tallest column, not the left one. A document sized
/// for the short left column leaves the right column clipped and fails the height rule.
#[test]
fn a_two_column_document_must_span_the_tallest_column() {
    let mut geometry = two_column_geometry();
    let left_height = geometry.pages[0].rows[2].frame.y + geometry.pages[0].rows[2].frame.height;
    geometry.pages[0].document.height = left_height;
    geometry.pages[0].document.width = 1170.0;
    let verdict = check(&geometry);
    assert!(
        verdict
            .violations
            .iter()
            .any(|violation| violation.kind == GeometryViolationKind::DocumentHeight),
        "a short two-column document must fail document-height: {}",
        verdict.summary()
    );
}

/// The default 720x620 and 900x700 test windows keep the exact existing pane rectangle and the
/// one-column 760 pt page; only the 920 pt+ detail widths take the responsive branch.
#[test]
fn the_720_and_900_test_windows_keep_their_exact_pane_geometry() {
    use glance_core::settings_geometry::pane_rect;

    let default = pane_rect(
        Rect::new(222.0, 0.0, 498.0, 620.0),
        Rect::new(0.0, 0.0, 720.0, 588.0),
    );
    assert_eq!(default, Rect::new(24.0, 16.0, 450.0, 564.0));
    let nine_hundred = pane_rect(
        Rect::new(222.0, 0.0, 678.0, 700.0),
        Rect::new(0.0, 0.0, 900.0, 668.0),
    );
    assert_eq!(nine_hundred, Rect::new(24.0, 16.0, 630.0, 644.0));
    for pane in [default, nine_hundred] {
        assert_eq!(
            page_layout_metrics(pane.width),
            SettingsLayoutMode::SingleColumn { max_width: 760.0 },
            "pane {} must keep the single-column page",
            pane.width
        );
    }
}

/// The wide page adds no rows and no controls: the same roster moves into two columns.
#[test]
fn the_two_column_tree_keeps_the_single_column_rosters() {
    let single = general_page();
    let wide = two_column_geometry();
    assert_eq!(wide.pages[0].expected_rows, single.expected_rows);
    assert_eq!(wide.pages[0].expected_controls, single.expected_controls);
    assert_eq!(
        wide.pages[0]
            .rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        single
            .rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>()
    );
}

/// A wide General page as the two-column tree builds it: the header spans the container; the
/// left column is Display (section + card); the right column is Timing and Privacy. Column
/// width is (1180 - 24) / 2 = 578, here on a 1170 pt document clipped to 573 each.
fn two_column_geometry() -> SettingsGeometry {
    let rows = [
        ("page-header", 0.0, 0.0, 1170.0, 96.0),
        ("section-display", 0.0, 104.0, 200.0, 18.0),
        ("card-display", 0.0, 128.0, 573.0, 148.0),
        ("section-timing", 597.0, 104.0, 200.0, 18.0),
        ("card-timing", 597.0, 128.0, 573.0, 126.0),
        ("section-privacy", 597.0, 259.0, 200.0, 18.0),
        ("card-privacy", 597.0, 283.0, 573.0, 99.0),
    ];
    let controls = [
        ("display", 16.0, 140.0),
        ("auto-switch", 16.0, 180.0),
        ("fullscreen", 16.0, 210.0),
        ("hover-dec", 613.0, 150.0),
        ("hover-slider", 613.0, 170.0),
        ("hover-inc", 613.0, 190.0),
        ("dormant-timeout", 613.0, 210.0),
        ("motion-speed", 613.0, 150.0),
        ("motion-preview", 613.0, 180.0),
        ("exclude-capture", 613.0, 300.0),
        ("menu-bar-icon", 613.0, 330.0),
    ];
    let page = SettingsPageGeometry {
        tab: SettingsTab::General,
        laid_out: true,
        scroll: Rect::new(24.0, 16.0, 1170.0, 836.0),
        document: Rect::new(0.0, 0.0, 1170.0, 382.0),
        content_height: 382.0,
        clip_height: 836.0,
        rows: rows
            .iter()
            .map(|(id, x, y, width, height)| SettingsRowGeometry {
                id: (*id).to_owned(),
                frame: Rect::new(*x, *y, *width, *height),
                hidden: false,
                alpha: 1.0,
            })
            .collect(),
        expected_rows: rows.iter().map(|(id, ..)| (*id).to_owned()).collect(),
        controls: controls
            .iter()
            .map(|(id, x, y)| SettingsControlGeometry {
                id: (*id).to_owned(),
                frame: Rect::new(*x, *y, 160.0, 20.0),
                hidden: false,
                alpha: 1.0,
                enabled: true,
            })
            .collect(),
        expected_controls: controls.iter().map(|(id, ..)| (*id).to_owned()).collect(),
    };
    SettingsGeometry {
        active: SettingsTab::General,
        dark: false,
        window: Rect::new(0.0, 0.0, 1440.0, 900.0),
        content: Rect::new(0.0, 0.0, 1440.0, 900.0),
        detail: Rect::new(222.0, 0.0, 1218.0, 900.0),
        scroll: Rect::new(24.0, 16.0, 1170.0, 836.0),
        expected_scroll: Rect::new(24.0, 16.0, 1170.0, 836.0),
        pages: vec![page],
    }
}
