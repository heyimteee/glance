//! Native Settings page completeness over a laid-out [`UiTree`].
//!
//! The pure kernel carries the same [`crate::settings_geometry::check`] rule the shipped window
//! uses: the tree is snapshotted into [`SettingsGeometry`] at every lifecycle event, and the
//! active page must have every expected row/control present, visible, non-empty and inside its
//! document; the document height must equal the content height; and the clipped scroll viewport
//! must fill the pane the window's layout intends.

use crate::display::Rect as CoreRect;
use crate::platform::SettingsTab;
use crate::settings_geometry::{
    GeometryViolation, SETTINGS_SIDEBAR_WIDTH, SettingsControlGeometry, SettingsGeometry,
    SettingsPageGeometry, SettingsRowGeometry, check, tab_label,
};
use crate::settings_registry::{SettingPage, page_settings};
use glance_design::geometry::Rect;

use crate::ui::layout::{LaidOutNode, UiTree};

/// Stable root key of the whole native Settings window view.
pub const SETTINGS_WINDOW_ROOT_KEY: &str = "settings-window-root";
/// Stable key of the page host beside the sidebar.
pub const SETTINGS_PAGE_HOST_KEY: &str = "settings-window-page";

fn page_for_tab(tab: SettingsTab) -> SettingPage {
    match tab {
        SettingsTab::General => SettingPage::General,
        SettingsTab::MediaAndCalendar => SettingPage::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance => SettingPage::MemoryAndPerformance,
    }
}

fn tab_root_key(tab: SettingsTab) -> String {
    format!("settings-{}-root", tab_label(tab))
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    if out.is_empty() {
        "section".to_owned()
    } else {
        out
    }
}

fn extra_card_keys(tab: SettingsTab) -> &'static [&'static str] {
    match tab {
        SettingsTab::General => &["card-preview"],
        SettingsTab::MediaAndCalendar => &[
            "card-calendar-status",
            "card-media-helper",
            "card-media-fixture",
        ],
        SettingsTab::MemoryAndPerformance => &[
            "card-memory-summary",
            "card-memory-subsystems",
            "card-memory-ledger",
        ],
    }
}

fn extra_control_keys(tab: SettingsTab) -> &'static [&'static str] {
    match tab {
        SettingsTab::General => &["preview-button"],
        SettingsTab::MediaAndCalendar => &["calendar-cta"],
        SettingsTab::MemoryAndPerformance => &[],
    }
}

/// Every top-level row the native page renders, in build order: the page header plus the
/// registry section cards and the page's extra cards.
pub fn expected_row_keys(tab: SettingsTab) -> Vec<String> {
    let root = tab_root_key(tab);
    let mut rows = vec![format!("{root}-header")];
    let mut sections: Vec<String> = Vec::new();
    for row in page_settings(page_for_tab(tab)) {
        if !sections.iter().any(|section| section == row.section) {
            sections.push(row.section.to_owned());
        }
    }
    for section in sections {
        rows.push(format!("{root}-card-{}", slug(&section)));
    }
    rows.extend(extra_card_keys(tab).iter().map(|key| (*key).to_owned()));
    rows
}

/// Every interactive control the native page renders, in build order.
pub fn expected_control_keys(tab: SettingsTab) -> Vec<String> {
    let mut controls: Vec<String> = page_settings(page_for_tab(tab))
        .into_iter()
        .map(|row| row.ui_id.to_owned())
        .collect();
    controls.extend(extra_control_keys(tab).iter().map(|key| (*key).to_owned()));
    controls
}

/// The Settings tab mounted in `tree`, derived from the page root key.
pub fn active_tab_from_tree(tree: &UiTree) -> Option<SettingsTab> {
    for tab in [
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
    ] {
        if tree.node_by_key(&tab_root_key(tab)).is_some() {
            return Some(tab);
        }
    }
    None
}

fn to_core(rect: Rect) -> CoreRect {
    CoreRect::new(rect.x, rect.y, rect.width, rect.height)
}

fn relative_frame(node: &LaidOutNode, origin: Rect) -> Rect {
    Rect::new(
        node.rect.x - origin.x,
        node.rect.y - origin.y,
        node.rect.width,
        node.rect.height,
    )
}

/// Snapshots a laid-out Settings window [`UiTree`] into the one
/// [`SettingsGeometry`] completeness structure. Returns `None` for trees that are not the
/// whole Settings window or have no recognized page root.
pub fn settings_tree_geometry(tree: &UiTree, dark: bool) -> Option<SettingsGeometry> {
    let root = tree.root()?;
    if root.key.as_str() != SETTINGS_WINDOW_ROOT_KEY {
        return None;
    }
    let active = active_tab_from_tree(tree)?;
    let slug = tab_label(active);
    let scroll_key = format!("settings-{slug}-scroll");
    let document_key = format!("settings-{slug}-document");

    let scroll_node = tree.node_by_key(&scroll_key);
    let scroll = scroll_node.map_or(Rect::default(), |node| node.rect);
    let document_node = tree.node_by_key(&document_key);
    let document = document_node.map_or(Rect::default(), |node| node.rect);

    let expected_rows = expected_row_keys(active);
    let mut rows = Vec::with_capacity(expected_rows.len());
    for key in &expected_rows {
        if let Some(node) = tree.node_by_key(key) {
            let frame = to_core(relative_frame(node, document));
            rows.push(SettingsRowGeometry {
                id: key.clone(),
                frame,
                hidden: !node.visible,
                alpha: if node.visible { 1.0 } else { 0.0 },
            });
        }
    }
    let content_height = rows
        .iter()
        .map(|row| row.frame.y + row.frame.height)
        .fold(0.0_f32, f32::max);

    let expected_controls = expected_control_keys(active);
    let mut controls = Vec::with_capacity(expected_controls.len());
    for key in &expected_controls {
        if let Some(node) = tree.node_by_key(key) {
            let frame = to_core(relative_frame(node, document));
            controls.push(SettingsControlGeometry {
                id: key.clone(),
                frame,
                hidden: !node.visible,
                alpha: if node.visible { 1.0 } else { 0.0 },
                enabled: node.visible,
            });
        }
    }

    let page = SettingsPageGeometry {
        tab: active,
        laid_out: true,
        scroll: to_core(scroll),
        document: CoreRect::new(0.0, 0.0, document.width, document.height),
        content_height,
        clip_height: scroll.height,
        rows,
        expected_rows,
        controls,
        expected_controls,
    };

    // The pane rectangle is derived from the window width and sidebar, not copied from a
    // child view's frame: a stale or short scroll then fails the scroll-frame rule.
    let expected_scroll = CoreRect::new(
        SETTINGS_SIDEBAR_WIDTH,
        0.0,
        (root.rect.width - SETTINGS_SIDEBAR_WIDTH).max(0.0),
        root.rect.height,
    );
    let window = to_core(root.rect);

    Some(SettingsGeometry {
        active,
        dark,
        window,
        content: window,
        detail: expected_scroll,
        scroll: to_core(scroll),
        expected_scroll,
        pages: vec![page],
    })
}

/// Runs the one Settings Page Completeness check over a laid-out tree.
pub fn check_settings_completeness(tree: &UiTree) -> Vec<GeometryViolation> {
    let Some(geometry) = settings_tree_geometry(tree, false) else {
        return Vec::new();
    };
    check(&geometry).violations
}
