//! The live-Settings side of the typed harness protocol (ADR 0010).
//!
//! `snapshot` is the product-authored state the harness reads; no harness code inspects the
//! view tree itself. The module is compiled only with the `harness` feature (ADR 0009).

use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{ClassType, DefinedClass, MainThreadMarker, msg_send};
use objc2_app_kit::{NSApplication, NSUserInterfaceItemIdentification, NSView, NSWindow};
use objc2_foundation::NSRect;

use glance_core::display::Rect;
use glance_core::harness::{
    Action, FocusRole, Predicate, SettingsFocus, SettingsSnapshot, Snapshot,
};
use glance_core::settings::{tab_from_index, tab_index};
use glance_core::settings_geometry::SettingsGeometry;
use glance_core::settings_page_build::PageBuildPhase;

use super::{WINDOW, geometry};

/// One deliberate snapshot fault, for the red proof only. It never changes the live view.
#[derive(Clone, Debug, Default)]
pub struct Fault {
    drop_row: Option<String>,
    hide_row: Option<String>,
    off_document_row: Option<String>,
    drop_control: Option<String>,
    off_document_control: Option<String>,
    hold_page_build: Option<PageBuildPhase>,
}

impl Fault {
    /// Parses `drop-row:<id>`, `hide-row:<id>`, `off-document-row:<id>`,
    /// `drop-control:<id>`, `off-document-control:<id>` and
    /// `hold-page-build:<construct|layout|raster>`; `None` for an empty value.
    /// `off-document-*` moves the element past the page document, the shape a stale layout
    /// leaves behind; the check must name it rather than skipping it. `hold-page-build` keeps
    /// the next page-build phase unfinished long enough for the scenario to select, close or
    /// resize mid-build.
    pub fn parse(value: Option<&str>) -> Option<Self> {
        let value = value?;
        let (kind, id) = value.split_once(':')?;
        if id.is_empty() {
            return None;
        }
        match kind {
            "drop-row" => Some(Self {
                drop_row: Some(id.to_owned()),
                ..Self::default()
            }),
            "hide-row" => Some(Self {
                hide_row: Some(id.to_owned()),
                ..Self::default()
            }),
            "off-document-row" => Some(Self {
                off_document_row: Some(id.to_owned()),
                ..Self::default()
            }),
            "drop-control" => Some(Self {
                drop_control: Some(id.to_owned()),
                ..Self::default()
            }),
            "off-document-control" => Some(Self {
                off_document_control: Some(id.to_owned()),
                ..Self::default()
            }),
            "hold-page-build" => {
                let phase = match id {
                    "construct" => PageBuildPhase::Construct,
                    "layout" => PageBuildPhase::Layout,
                    "raster" => PageBuildPhase::Raster,
                    _ => return None,
                };
                Some(Self {
                    hold_page_build: Some(phase),
                    ..Self::default()
                })
            }
            _ => None,
        }
    }
}

/// The phase the scenario asked to hold unfinished, if any.
pub fn page_build_hold() -> Option<PageBuildPhase> {
    FAULT
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().and_then(|fault| fault.hold_page_build))
}

static FAULT: Mutex<Option<Fault>> = Mutex::new(None);

/// Installs the snapshot fault (dev builds only; used to prove the check fails and names a row).
pub fn set_fault(fault: Option<Fault>) {
    if let Ok(mut slot) = FAULT.lock() {
        *slot = fault;
    }
}

/// A Settings snapshot plus the derived invariant result.
pub fn snapshot() -> Snapshot {
    Snapshot::capture(settings_snapshot())
}

/// The raw Settings surface state at one instant.
pub fn settings_snapshot() -> SettingsSnapshot {
    let fault = FAULT.lock().ok().and_then(|slot| slot.clone());
    WINDOW.with(|slot| {
        let guard = slot.borrow();
        let Some(open) = guard.as_ref() else {
            return SettingsSnapshot {
                open: false,
                ready: false,
                visible: false,
                active_tab: None,
                geometry: None,
                focus: SettingsFocus::default(),
            };
        };
        let status = &open.status;
        let open_flag = status.is_open();
        let ready = status.is_ready();
        let ui_guard = open.controller.ivars().ui.borrow();
        let Some(ui) = ui_guard.as_ref() else {
            return SettingsSnapshot {
                open: open_flag,
                ready,
                visible: false,
                active_tab: None,
                geometry: None,
                focus: SettingsFocus::default(),
            };
        };
        let mut geometry = geometry::snapshot(ui);
        apply_fault(&mut geometry, fault.as_ref());
        SettingsSnapshot {
            open: open_flag,
            ready,
            visible: status.is_visible() && ui.window.isVisible(),
            active_tab: tab_from_index(ui.pane),
            geometry,
            focus: focus_snapshot(ui),
        }
    })
}

/// True when `predicate` holds for `settings`. The caller waits for this; no fixed sleeps.
pub fn predicate_holds(predicate: &Predicate, settings: &SettingsSnapshot) -> bool {
    let page_ready = settings.geometry.as_ref().is_some_and(|geometry| {
        geometry
            .pages
            .iter()
            .find(|page| page.tab == geometry.active)
            .is_some_and(|page| page.laid_out)
    });
    match predicate {
        Predicate::Open => settings.open && settings.ready && page_ready,
        Predicate::Closed => !settings.open,
        Predicate::PageReady => settings.open && settings.ready && page_ready,
        Predicate::Page { tab } => settings.open && settings.active_tab == Some(*tab) && page_ready,
        Predicate::Size {
            width,
            height,
            tolerance,
        } => {
            settings.geometry.as_ref().is_some_and(|geometry| {
                (geometry.window.width - width).abs() <= *tolerance
                    && (geometry.window.height - height).abs() <= *tolerance
            }) && page_ready
        }
    }
}

/// Applies the acts that live entirely in the Settings module. Open/Reopen are driven by the
/// app host because the normal open path belongs to the status-menu controller.
pub fn act(action: &Action) -> Result<(), String> {
    match action {
        Action::Close => {
            super::close_active();
            Ok(())
        }
        Action::ShowPage { tab } => {
            super::qa_select_pane(tab_index(*tab));
            Ok(())
        }
        Action::Resize { width, height } => {
            super::qa_resize(f64::from(*width), f64::from(*height));
            Ok(())
        }
        Action::Open | Action::Reopen | Action::SimulateWake { .. } => {
            Err(String::from("handled by the app host"))
        }
    }
}

fn apply_fault(geometry: &mut Option<SettingsGeometry>, fault: Option<&Fault>) {
    let (Some(geometry), Some(fault)) = (geometry.as_mut(), fault) else {
        return;
    };
    for page in &mut geometry.pages {
        if let Some(row) = fault.drop_row.as_deref() {
            page.rows.retain(|candidate| candidate.id != row);
        }
        if let Some(row) = fault.hide_row.as_deref() {
            for candidate in &mut page.rows {
                if candidate.id == row {
                    candidate.hidden = true;
                    candidate.alpha = 0.0;
                }
            }
        }
        if let Some(row) = fault.off_document_row.as_deref() {
            let document_height = page.document.height;
            for candidate in &mut page.rows {
                if candidate.id == row {
                    candidate.frame.y = document_height + 40.0;
                }
            }
        }
        if let Some(control) = fault.drop_control.as_deref() {
            page.controls.retain(|candidate| candidate.id != control);
        }
        if let Some(control) = fault.off_document_control.as_deref() {
            let document_height = page.document.height;
            for candidate in &mut page.controls {
                if candidate.id == control {
                    candidate.frame.y = document_height + 40.0;
                }
            }
        }
    }
}

fn focus_snapshot(ui: &super::Ui) -> SettingsFocus {
    let mtm = MainThreadMarker::new();
    let app_active = mtm.is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive());
    let mut focus = SettingsFocus {
        app_active,
        key: ui.window.isKeyWindow(),
        main: ui.window.isMainWindow(),
        ..SettingsFocus::default()
    };
    let Some(responder) = ui.window.firstResponder() else {
        return focus;
    };
    // SAFETY: the responder is live; `isKindOfClass:` is a read-only runtime query.
    let is_view: bool = unsafe { msg_send![&*responder, isKindOfClass: NSView::class()] };
    if !is_view {
        focus.first_responder = Some(
            AnyObject::class(&responder)
                .name()
                .to_string_lossy()
                .into_owned(),
        );
        // The window itself is the remaining responder; it belongs to Settings.
        focus.in_settings = true;
        return focus;
    }
    // SAFETY: `is_view` proved the responder's dynamic type is NSView.
    let view: &NSView = unsafe { &*(objc2::rc::Retained::as_ptr(&responder) as *const NSView) };
    focus.first_responder = Some(view_label(view));
    focus.in_settings = view.window().is_some_and(|window| {
        // SAFETY: both windows are live; the cast only aligns the subclass pointer type.
        std::ptr::eq(
            Retained::as_ptr(&window).cast::<NSWindow>(),
            Retained::as_ptr(&ui.window) as *const NSWindow,
        )
    });
    if !focus.in_settings {
        focus.role = FocusRole::Foreign;
        return focus;
    }
    let document = ui
        .scrolls
        .get(ui.pane)
        .and_then(|scroll| scroll.as_ref())
        .and_then(|scroll| scroll.documentView());
    focus.role = if document
        .as_ref()
        .is_some_and(|document| is_descendant(view, document))
    {
        FocusRole::PageControl
    } else if is_descendant(view, &ui.table) {
        FocusRole::Sidebar
    } else {
        FocusRole::SettingsOther
    };
    focus.hidden = view.isHiddenOrHasHiddenAncestor();
    focus.alpha = view.alphaValue();
    if let Some(document) = document.as_ref() {
        let frame = view.convertRect_toView(view.bounds(), Some(document));
        focus.frame = Some(rect(frame));
        let visible = document.visibleRect();
        focus.in_viewport = intersects(frame, visible);
        focus.in_page = is_descendant(view, document);
    }
    focus
}

fn view_label(view: &NSView) -> String {
    if let Some(id) = view.identifier() {
        let id = id.to_string();
        if !id.is_empty() {
            return id;
        }
    }
    AnyObject::class(view).name().to_string_lossy().into_owned()
}

fn is_descendant(view: &NSView, ancestor: &NSView) -> bool {
    if std::ptr::eq(view, ancestor) {
        return true;
    }
    // SAFETY: both views are live; `superview` returns a retained parent and is read-only.
    let mut current = unsafe { view.superview() };
    while let Some(parent) = current {
        if std::ptr::eq(&*parent, ancestor) {
            return true;
        }
        // SAFETY: `parent` is live; `superview` is read-only.
        current = unsafe { parent.superview() };
    }
    false
}

fn intersects(a: NSRect, b: NSRect) -> bool {
    let overlap_x =
        (a.origin.x + a.size.width).min(b.origin.x + b.size.width) - a.origin.x.max(b.origin.x);
    let overlap_y =
        (a.origin.y + a.size.height).min(b.origin.y + b.size.height) - a.origin.y.max(b.origin.y);
    overlap_x > 0.5 && overlap_y > 0.5
}

fn rect(rect: NSRect) -> Rect {
    Rect::new(
        rect.origin.x as f32,
        rect.origin.y as f32,
        rect.size.width as f32,
        rect.size.height as f32,
    )
}
