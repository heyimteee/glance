// REG-T91-1: see docs/regressions.md

//! Snapshots the live Settings view tree into [`glance_core::settings_geometry`] and writes the
//! `settings.geometry` diagnostic event.
//!
//! The snapshot is taken at the lifecycle events a clipped or half-drawn page can appear:
//! open, page switch, resize, appearance change and close. The check itself is pure and lives in
//! glance-core, so the harness can run the same verdict on the same data.

use objc2::{ClassType, msg_send};
use objc2_app_kit::{NSControl, NSUserInterfaceItemIdentification};

use glance_core::diag::{self, Level};
use glance_core::display::Rect;
use glance_core::settings::tab_from_index;
use glance_core::settings_geometry::{
    SettingsControlGeometry, SettingsGeometry, SettingsPageGeometry, SettingsRowGeometry,
};

use super::Ui;

/// The stable event code a support report greps for.
pub const EVENT: &str = "settings.geometry";

/// The pane rectangle the window's own layout computes for the active page, in the detail
/// panel's coordinates. The visible scroll must fill it.
fn expected_pane(ui: &Ui) -> Rect {
    let detail_in_window = ui.detail.convertRect_toView(ui.detail.bounds(), None);
    let pane = glance_core::settings_geometry::pane_rect(
        rect(detail_in_window),
        rect(ui.window.contentLayoutRect()),
    );
    Rect::new(pane.x, pane.y, pane.width, pane.height)
}

/// Takes the snapshot. `None` before a window or page exists.
pub fn snapshot(ui: &Ui) -> Option<SettingsGeometry> {
    let content = ui.window.contentView()?;
    let mut pages = Vec::new();
    for (index, page) in ui.pages.iter().enumerate() {
        if page.is_none() {
            continue;
        }
        let Some(tab) = tab_from_index(index) else {
            continue;
        };
        let Some(scroll) = ui.scrolls[index].as_ref() else {
            continue;
        };
        let Some(document) = scroll.documentView() else {
            continue;
        };
        let Some(stack) = page_stack(ui, index) else {
            continue;
        };
        let Some(layout) = page_layout(ui, index) else {
            continue;
        };
        let rows: Vec<SettingsRowGeometry> = layout
            .rows(stack)
            .iter()
            .enumerate()
            .map(|(ordinal, row)| row_snapshot(row, ordinal, &document))
            .collect();
        let content_height = rows
            .iter()
            .map(|row| row.frame.y + row.frame.height)
            .fold(0.0, f32::max);
        let mut controls = Vec::new();
        collect_controls(
            stack,
            &document,
            super::pages::expected_controls(tab),
            &mut controls,
        );
        pages.push(SettingsPageGeometry {
            tab,
            // A page is laid out in full by `ensure_page` before it is stored, so a built page
            // is always laid out.
            laid_out: true,
            scroll: rect(scroll.frame()),
            document: rect(document.frame()),
            content_height,
            clip_height: scroll.contentView().frame().size.height as f32,
            rows,
            expected_rows: super::pages::expected_rows(tab)
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            controls,
            expected_controls: super::pages::expected_controls(tab)
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
        });
    }
    Some(SettingsGeometry {
        active: tab_from_index(ui.pane)?,
        dark: super::theme::is_dark(),
        window: rect(ui.window.frame()),
        content: rect(content.frame()),
        detail: rect(ui.detail.frame()),
        scroll: ui
            .page_scroll
            .as_ref()
            .map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |scroll| rect(scroll.frame())),
        expected_scroll: expected_pane(ui),
        pages,
    })
}

/// Writes one `settings.geometry` event: `ok`/`violations` plus every measured field the audit
/// asks for. A failing verdict is a warning naming the page and row.
pub fn emit(geometry: &SettingsGeometry, reason: &'static str, record_us: u64) {
    let verdict = geometry.verdict();
    let level = if verdict.is_ok() {
        Level::Info
    } else {
        Level::Warn
    };
    let mut event = diag::event(level, EVENT)
        .field("reason", reason)
        .field("ok", verdict.is_ok())
        .field("violations", verdict.summary())
        .field("us", record_us);
    for (key, value) in geometry.trace_fields() {
        event = event.field(key, value);
    }
    for violation in &verdict.violations {
        event = event.field(
            "violation",
            format!(
                "{}:{}:{} {}",
                glance_core::settings_geometry::tab_label(violation.tab),
                violation.row.as_deref().unwrap_or("page"),
                violation.kind.label(),
                violation.detail
            ),
        );
    }
    event.emit();
}

/// A stable fingerprint of the measured fields, so a resize that changes nothing is not logged
/// twice.
pub fn signature(geometry: &SettingsGeometry) -> String {
    geometry
        .trace_fields()
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn page_stack(ui: &Ui, index: usize) -> Option<&objc2_app_kit::NSStackView> {
    let stack = match index {
        0 => ui.general.as_ref().map(|pane| &pane.stack),
        1 => ui.media.as_ref().map(|pane| &pane.stack),
        2 => ui.memory.as_ref().map(|pane| &pane.stack),
        _ => None,
    }?;
    Some(stack)
}

/// The page's responsive container. It expands the page stack's two logical rows (header and
/// body) back into the flat top-level row roster in both the one-column and two-column tree.
fn page_layout(ui: &Ui, index: usize) -> Option<&super::views::PageLayout> {
    match index {
        0 => ui.general.as_ref().map(|pane| &pane.layout),
        1 => ui.media.as_ref().map(|pane| &pane.layout),
        2 => ui.memory.as_ref().map(|pane| &pane.layout),
        _ => None,
    }
}

/// Every expected control under `root`, with its frame in page-document coordinates. Control
/// identifiers sit on the control or on its small wrapper panel (the hover steppers), so the
/// walk keys on the identifier roster rather than the ObjC class; an empty identifier is not a
/// user control.
fn collect_controls(
    root: &objc2_app_kit::NSView,
    document: &objc2_app_kit::NSView,
    expected: &[&str],
    out: &mut Vec<SettingsControlGeometry>,
) {
    if let Some(identifier) = root.identifier() {
        let id = identifier.to_string();
        if expected.contains(&id.as_str()) {
            let frame = root.convertRect_toView(root.bounds(), Some(document));
            // SAFETY: `root` is live and `isKindOfClass:` is a read-only runtime query.
            let is_control: bool = unsafe { msg_send![root, isKindOfClass: NSControl::class()] };
            // SAFETY: `isEnabled` is only sent after the class query proved NSControl.
            let enabled: bool = if is_control {
                // SAFETY: `isEnabled` is only sent after the class query proved NSControl.
                unsafe { msg_send![root, isEnabled] }
            } else {
                true
            };
            out.push(SettingsControlGeometry {
                id,
                frame: rect(frame),
                hidden: root.isHiddenOrHasHiddenAncestor(),
                alpha: root.alphaValue(),
                enabled,
            });
        }
    }
    for subview in root.subviews().iter() {
        collect_controls(&subview, document, expected, out);
    }
}

fn row_snapshot(
    row: &objc2_app_kit::NSView,
    ordinal: usize,
    document: &objc2_app_kit::NSView,
) -> SettingsRowGeometry {
    let id = row
        .identifier()
        .map(|id| id.to_string())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}#{ordinal}",
                objc2::runtime::AnyObject::class(row)
                    .name()
                    .to_string_lossy()
            )
        });
    let (hidden, alpha) = (row.isHidden(), row.alphaValue());
    let frame = row.convertRect_toView(row.bounds(), Some(document));
    SettingsRowGeometry {
        id,
        frame: rect(frame),
        hidden,
        alpha,
    }
}

fn rect(rect: objc2_foundation::NSRect) -> Rect {
    Rect::new(
        rect.origin.x as f32,
        rect.origin.y as f32,
        rect.size.width as f32,
        rect.size.height as f32,
    )
}
