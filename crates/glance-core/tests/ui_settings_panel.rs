//! Native Settings panel layout, page completeness and lifecycle invariants (#198).

use glance_core::display::Rect as WindowRect;
use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsModel;
use glance_core::settings_geometry::{
    self, GeometryViolationKind, SettingsGeometry, SettingsLayoutMode, check as check_geometry,
};
use glance_core::ui::{
    InvariantViolation, LayoutEngine, UiTree, check_invariants, settings_tree_geometry,
    settings_window_view_for_viewport,
};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;

fn settings_tree(
    tab: SettingsTab,
    model: &SettingsModel,
    motion: &MotionContext,
    viewport: Size,
) -> UiTree {
    let view = settings_window_view_for_viewport(tab, model, motion, viewport);
    LayoutEngine::new().layout(&view, viewport, 1)
}

fn geometry(tree: &UiTree) -> SettingsGeometry {
    settings_tree_geometry(tree, false).expect("Settings window tree has geometry")
}

fn page<'a>(
    geometry: &'a SettingsGeometry,
    tab: SettingsTab,
) -> &'a settings_geometry::SettingsPageGeometry {
    geometry
        .pages
        .iter()
        .find(|page| page.tab == tab)
        .unwrap_or_else(|| panic!("missing page geometry for {tab:?}"))
}

#[test]
fn window_geometry_matches_the_approved_default_minimum_and_breakpoint() {
    assert_eq!(settings_geometry::SETTINGS_WINDOW_DEFAULT_WIDTH, 720.0);
    assert_eq!(settings_geometry::SETTINGS_WINDOW_DEFAULT_HEIGHT, 620.0);
    assert_eq!(settings_geometry::SETTINGS_WINDOW_MIN_WIDTH, 720.0);
    assert_eq!(settings_geometry::SETTINGS_WINDOW_MIN_HEIGHT, 500.0);
    assert_eq!(settings_geometry::SETTINGS_SIDEBAR_WIDTH, 222.0);

    assert!(!settings_geometry::settings_window_layout_mode(720.0).is_two_column());
    assert!(!settings_geometry::settings_window_layout_mode(1141.0).is_two_column());
    assert_eq!(
        settings_geometry::settings_window_layout_mode(1142.0),
        SettingsLayoutMode::TwoColumn {
            max_width: 1180.0,
            column_gap: 24.0,
        }
    );
    assert!(settings_geometry::settings_window_layout_mode(1600.0).is_two_column());
}

#[test]
fn window_frame_restore_defaults_to_720x620_centered_and_restores_a_fitting_frame() {
    let visible = WindowRect::new(0.0, 0.0, 1512.0, 944.0);
    let default = settings_geometry::restored_settings_window_frame(None, visible);
    assert!((default.width - 720.0).abs() < 0.5);
    assert!((default.height - 620.0).abs() < 0.5);
    assert!((default.x - (1512.0 - 720.0) / 2.0).abs() < 0.5);
    assert!((default.y - (944.0 - 620.0) / 2.0).abs() < 0.5);

    let saved = WindowRect::new(120.0, 80.0, 980.0, 700.0);
    let restored = settings_geometry::restored_settings_window_frame(Some(saved), visible);
    assert_eq!(restored, saved);

    // Too small restores are clamped to the approved minimum, and an off-screen frame is
    // pulled back into the visible frame.
    let tiny = WindowRect::new(-500.0, 4000.0, 300.0, 200.0);
    let clamped = settings_geometry::restored_settings_window_frame(Some(tiny), visible);
    assert!(clamped.width >= 720.0 - 0.5);
    assert!(clamped.height >= 500.0 - 0.5);
    assert!(clamped.x >= visible.x - 0.5);
    assert!(clamped.y >= visible.y - 0.5);
    assert!(clamped.x + clamped.width <= visible.x + visible.width + 0.5);
    assert!(clamped.y + clamped.height <= visible.y + visible.height + 0.5);
}

#[test]
fn all_three_pages_are_complete_at_the_720x620_default() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let viewport = Size::new(720.0, 620.0);

    for tab in [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ] {
        let tree = settings_tree(tab, &model, &motion, viewport);
        let geometry = geometry(&tree);
        assert_eq!(geometry.active, tab);
        let verdict = check_geometry(&geometry);
        assert!(
            verdict.is_ok(),
            "{tab:?} completeness violations: {}",
            verdict.summary()
        );
        let page = page(&geometry, tab);
        assert_eq!(page.rows.len(), page.expected_rows.len(), "{tab:?} rows");
        assert_eq!(
            page.controls.len(),
            page.expected_controls.len(),
            "{tab:?} controls"
        );
        assert!(
            page.rows.iter().all(|row| !row.hidden),
            "{tab:?} rows visible"
        );
        assert!(
            page.controls
                .iter()
                .filter(|control| !control.hidden)
                .all(|control| control.frame.width > 0.5 && control.frame.height > 0.5),
            "{tab:?} visible controls have frames"
        );
        assert!(
            page.scroll.width > 0.0 && page.scroll.height > 0.0,
            "{tab:?} scroll has a frame"
        );
        assert!(
            (page.document.height - page.content_height).abs() <= 0.5,
            "{tab:?} document height {} != content height {}",
            page.document.height,
            page.content_height
        );
        // The scroll viewport fills the pane the window's layout intends.
        assert!(
            (page.scroll.x - geometry.expected_scroll.x).abs() <= 1.0
                && (page.scroll.y - geometry.expected_scroll.y).abs() <= 1.0
                && (page.scroll.width - geometry.expected_scroll.width).abs() <= 1.0
                && (page.scroll.height - geometry.expected_scroll.height).abs() <= 1.0,
            "{tab:?} scroll {:?} does not fill pane {:?}",
            page.scroll,
            geometry.expected_scroll
        );
    }
}

#[test]
fn general_fits_without_scrolling_at_the_720x620_default() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let tree = settings_tree(
        SettingsTab::General,
        &model,
        &motion,
        Size::new(720.0, 620.0),
    );
    let geometry = geometry(&tree);
    let page = page(&geometry, SettingsTab::General);
    assert!(
        page.document.height <= page.clip_height + 0.5,
        "General content height {} exceeds the {} pt clip",
        page.document.height,
        page.clip_height
    );
    for row in &page.rows {
        assert!(!row.hidden, "row {} hidden", row.id);
        assert!(
            row.frame.y + row.frame.height <= page.document.height + 0.5,
            "row {} outside the document",
            row.id
        );
    }
    for control in &page.controls {
        assert!(!control.hidden, "control {} hidden", control.id);
        assert!(control.frame.width > 0.5 && control.frame.height > 0.5);
    }
}

#[test]
fn all_three_pages_are_complete_at_the_720x500_minimum() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    for tab in [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ] {
        let tree = settings_tree(tab, &model, &motion, Size::new(720.0, 500.0));
        let geometry = geometry(&tree);
        let verdict = check_geometry(&geometry);
        assert!(verdict.is_ok(), "{tab:?} at minimum: {}", verdict.summary());
    }
}

#[test]
fn pages_switch_to_two_columns_at_1142_points_and_stay_single_below_it() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);

    // The General page's cards sit in two distinct columns at 1142 pt wide.
    let wide = settings_tree(
        SettingsTab::General,
        &model,
        &motion,
        Size::new(1142.0, 620.0),
    );
    let wide_geometry = geometry(&wide);
    let wide_verdict = check_geometry(&wide_geometry);
    assert!(
        wide_verdict.is_ok(),
        "wide completeness: {}",
        wide_verdict.summary()
    );
    let wide_page = page(&wide_geometry, SettingsTab::General);
    let card_rows: Vec<&settings_geometry::SettingsRowGeometry> = wide_page
        .rows
        .iter()
        .filter(|row| row.id != "settings-general-root-header")
        .collect();
    assert!(
        card_rows.len() >= 4,
        "expected several cards: {card_rows:?}"
    );
    let min_x = card_rows
        .iter()
        .map(|row| row.frame.x)
        .fold(f32::INFINITY, f32::min);
    let max_x = card_rows
        .iter()
        .map(|row| row.frame.x)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_x - min_x > 200.0,
        "cards at 1142 pt must be split across two columns (x range {min_x}..{max_x})"
    );
    for row in &card_rows {
        assert!(
            row.frame.x >= -0.5 && row.frame.x + row.frame.width <= wide_page.document.width + 0.5,
            "card {} {} escapes the wide document width {}",
            row.id,
            row.frame.x + row.frame.width,
            wide_page.document.width
        );
    }

    // One point narrower stays the single column page.
    let narrow = settings_tree(
        SettingsTab::General,
        &model,
        &motion,
        Size::new(1141.0, 620.0),
    );
    let narrow_geometry = geometry(&narrow);
    let narrow_page = page(&narrow_geometry, SettingsTab::General);
    let narrow_cards: Vec<f32> = narrow_page
        .rows
        .iter()
        .filter(|row| row.id != "settings-general-root-header")
        .map(|row| row.frame.x)
        .collect();
    assert!(!narrow_cards.is_empty());
    let first = narrow_cards[0];
    assert!(
        narrow_cards.iter().all(|x| (x - first).abs() <= 0.5),
        "single column cards must share one x: {narrow_cards:?}"
    );
}

#[test]
fn clean_window_trees_pass_invariants_including_page_completeness() {
    let model = SettingsModel::default();
    let normal = MotionContext::new(false);
    let reduced = MotionContext::new(true);
    for tab in [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ] {
        let view = settings_window_view_for_viewport(tab, &model, &normal, Size::new(720.0, 620.0));
        let tree = LayoutEngine::new().layout(&view, Size::new(720.0, 620.0), 1);
        let expected = match tab {
            SettingsTab::General => glance_core::ui::general_setting_ids(),
            SettingsTab::MediaAndCalendar => glance_core::ui::media_setting_ids(),
            SettingsTab::MemoryAndPerformance => glance_core::ui::memory_setting_ids(),
        };
        assert_eq!(
            check_invariants(&tree, &normal, Some(&expected)),
            Vec::new(),
            "{tab:?} normal invariants"
        );
        assert_eq!(
            check_invariants(&tree, &reduced, Some(&expected)),
            Vec::new(),
            "{tab:?} reduced invariants"
        );
    }
}

fn completeness_violations(tree: &UiTree, motion: &MotionContext) -> Vec<InvariantViolation> {
    let expected = glance_core::ui::general_setting_ids();
    check_invariants(tree, motion, Some(&expected))
        .into_iter()
        .filter(|violation| matches!(violation, InvariantViolation::SettingsCompleteness { .. }))
        .collect()
}

fn has_kind(violations: &[InvariantViolation], kind: GeometryViolationKind) -> bool {
    violations.iter().any(|violation| {
        matches!(
            violation,
            InvariantViolation::SettingsCompleteness { kind: actual, .. } if *actual == kind
        )
    })
}

#[test]
fn invariants_report_each_page_completeness_violation() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let clean = settings_tree(
        SettingsTab::General,
        &model,
        &motion,
        Size::new(720.0, 620.0),
    );
    assert!(completeness_violations(&clean, &motion).is_empty());

    // Hidden row.
    let mut hidden = clean.clone();
    hidden
        .nodes
        .iter_mut()
        .find(|node| node.key.as_str() == "settings-general-root-header")
        .expect("header node")
        .visible = false;
    let violations = completeness_violations(&hidden, &motion);
    assert!(
        has_kind(&violations, GeometryViolationKind::Hidden),
        "expected hidden row violation, got {violations:?}"
    );

    // Control outside the page document.
    let mut outside = clean.clone();
    outside
        .nodes
        .iter_mut()
        .find(|node| node.key.as_str() == "preview-button")
        .expect("preview button")
        .rect
        .x = 20_000.0;
    let violations = completeness_violations(&outside, &motion);
    assert!(
        has_kind(&violations, GeometryViolationKind::OutsideDocument),
        "expected outside-document violation, got {violations:?}"
    );

    // Document height taller than its content.
    let mut stretched = clean.clone();
    stretched
        .nodes
        .iter_mut()
        .find(|node| node.key.as_str() == "settings-general-document")
        .expect("document node")
        .rect
        .height += 400.0;
    let violations = completeness_violations(&stretched, &motion);
    assert!(
        has_kind(&violations, GeometryViolationKind::DocumentHeight),
        "expected document-height violation, got {violations:?}"
    );

    // Active scroll not filling the pane.
    let mut short_scroll = clean.clone();
    let scroll = short_scroll
        .nodes
        .iter_mut()
        .find(|node| node.key.as_str() == "settings-general-scroll")
        .expect("scroll node");
    scroll.rect.width -= 120.0;
    let violations = completeness_violations(&short_scroll, &motion);
    assert!(
        has_kind(&violations, GeometryViolationKind::ScrollFrame),
        "expected scroll-frame violation, got {violations:?}"
    );

    // Missing expected row.
    let mut missing = clean.clone();
    let header = missing
        .nodes
        .iter()
        .position(|node| node.key.as_str() == "settings-general-root-header")
        .expect("header node");
    missing.nodes.remove(header);
    let violations = completeness_violations(&missing, &motion);
    assert!(
        has_kind(&violations, GeometryViolationKind::Missing),
        "expected missing row violation, got {violations:?}"
    );
}

#[test]
fn native_settings_view_code_has_no_auto_layout_manual_frames_or_forced_layout() {
    use std::fs;
    use std::path::PathBuf;

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("workspace root")
        .to_path_buf();
    let files = [
        "crates/glance-core/src/ui/settings_view.rs",
        "crates/glance-core/src/ui/settings_completeness.rs",
        "crates/glance-ui-native/src/settings_host.rs",
        "crates/glance-ui-native/src/macos/settings_window_native.rs",
        "crates/glance-app/src/native_settings.rs",
    ];
    let forbidden = [
        "NSLayoutConstraint",
        "setTranslatesAutoresizingMaskIntoConstraints",
        "layoutSubtreeIfNeeded",
        "displayIfNeeded",
        "setNeedsLayout",
        "setNeedsDisplay",
        "setFrame(",
        "setFrameSize(",
        "setFrameOrigin(",
        "setBoundsSize(",
    ];
    for file in files {
        let path = root.join(file);
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        for pattern in forbidden {
            assert!(
                !source.contains(pattern),
                "{file} must not contain `{pattern}` on the native Settings path"
            );
        }
    }
}
