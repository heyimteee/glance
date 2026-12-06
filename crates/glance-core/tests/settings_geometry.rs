//! The Settings geometry completeness check, driven as the product and harness will call it.

use glance_core::display::Rect;
use glance_core::platform::SettingsTab;
use glance_core::settings_geometry::{
    GeometryViolationKind, SettingsGeometry, SettingsPageGeometry, SettingsRowGeometry, check,
};

/// The General page at the default 720x500 window, shaped like the certified build: a 450 pt
/// document whose content is 559 pt inside a 448 pt clip.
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
    SettingsPageGeometry {
        tab: SettingsTab::General,
        laid_out: true,
        predisplayed: true,
        cards_laid_out: 7,
        document: Rect::new(0.0, 0.0, 450.0, 559.0),
        content_height: 559.0,
        clip_height: 448.0,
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
    }
}

fn geometry() -> SettingsGeometry {
    SettingsGeometry {
        active: SettingsTab::General,
        dark: false,
        window: Rect::new(0.0, 0.0, 720.0, 500.0),
        content: Rect::new(0.0, 0.0, 720.0, 500.0),
        detail: Rect::new(222.0, 0.0, 498.0, 500.0),
        scroll: Rect::new(24.0, 8.0, 450.0, 448.0),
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

// REG-199: see docs/regressions.md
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

// REG-199: see docs/regressions.md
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

// REG-199: see docs/regressions.md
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

#[test]
fn the_trace_record_carries_every_audit_field() {
    let mut geometry = geometry();
    geometry.pages[0].rows[0].hidden = true;
    let verdict = check(&geometry);
    let fields = geometry.trace_fields();
    let keys: Vec<&str> = fields.iter().map(|(key, _)| *key).collect();
    for expected in [
        "active", "window", "content", "detail", "scroll", "page", "row",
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
        "doc=450.0x559.0",
        "content_h=559.0",
        "clip_h=448.0",
        "rows=7/7",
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
    assert!(verdict.summary().contains("page-header:hidden"));
}
