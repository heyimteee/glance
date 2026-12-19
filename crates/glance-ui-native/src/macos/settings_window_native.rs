//! Thin macOS non-activating `NSPanel` host for the declarative native Settings surface.
//!
//! The panel owns one [`NativeSettingsHost<AppKitBackend>`], attaches its root `NSView` to the
//! panel's content view, and never activates the application or makes itself key. There is no
//! Metal device or `CAMetalLayer` anywhere on this path.

#![cfg(target_os = "macos")]

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSBackingStoreType, NSPanel, NSWindowLevel, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use glance_core::platform::SettingsTab;
use glance_core::settings::{MemoryPresentation, SettingsModel};
use glance_core::ui::{InvariantViolation, NodeKey, UiActionEvent};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;

use crate::macos::AppKitBackend;
use crate::macos::objc_guard;
use crate::runtime::CommitReport;
use crate::settings_host::NativeSettingsHost;

/// Non-activating `NSPanel` hosting the native Settings view tree.
pub struct NativeSettingsPanel {
    panel: Retained<NSPanel>,
    host: NativeSettingsHost<AppKitBackend>,
    closed: bool,
}

impl NativeSettingsPanel {
    /// Creates a non-activating `.titled` + `.closable` panel, mounts `model`'s active tab
    /// into an [`AppKitBackend`], attaches the root view to the panel content view and orders
    /// the panel front without activating the app or making it key.
    ///
    /// When `shadow_level` is `Some(level)`, the panel is placed at that window level,
    /// ignores mouse events and is ordered in below wallpaper for shadow-mode harness runs.
    pub fn new(
        mtm: MainThreadMarker,
        viewport: Size,
        model: &SettingsModel,
        motion: &MotionContext,
        shadow_level: Option<i32>,
    ) -> Option<Self> {
        objc_guard("glance-ui-native.settings_panel.new", None, || {
            let width = f64::from(viewport.width);
            let height = f64::from(viewport.height);
            if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
                return None;
            }
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
            let style = NSWindowStyleMask::NonactivatingPanel
                | NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable;
            // `mtm` proves main-thread execution; `frame` is finite and positive and `NSPanel`
            // is allocated on the main thread with buffered backing and deferred = false.
            let panel: Retained<NSPanel> = NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: the Rust `Retained<NSPanel>` owns the panel lifetime, so AppKit must
            // not release it when the user closes it.
            unsafe {
                panel.setReleasedWhenClosed(false);
            }
            panel.setHidesOnDeactivate(false);
            panel.setTitle(&NSString::from_str("Settings"));
            if let Some(level) = shadow_level {
                panel.setLevel(level as NSWindowLevel);
                panel.setIgnoresMouseEvents(true);
            }

            let host = NativeSettingsHost::build(AppKitBackend::new(mtm), viewport, model, motion);
            if let Some(root_view) = host.backend().root_view()
                && let Some(content_view) = panel.contentView()
            {
                root_view.setFrame(content_view.bounds());
                content_view.addSubview(root_view);
            }
            // Non-activating presentation: order front without `NSApp.activate` or
            // `makeKeyWindow`.
            panel.orderFrontRegardless();
            Some(Self {
                panel,
                host,
                closed: false,
            })
        })
    }

    /// Underlying non-activating panel.
    pub fn panel(&self) -> &NSPanel {
        &self.panel
    }

    /// The owned native Settings host.
    pub fn host(&self) -> &NativeSettingsHost<AppKitBackend> {
        &self.host
    }

    /// Mutable access to the owned native Settings host.
    pub fn host_mut(&mut self) -> &mut NativeSettingsHost<AppKitBackend> {
        &mut self.host
    }

    /// Applies a diffed model revision to the mounted Settings view.
    pub fn apply(
        &mut self,
        revision: u64,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.host.apply(revision, model, motion)
    }

    /// Switches the mounted Settings tab cleanly.
    pub fn select(
        &mut self,
        tab: SettingsTab,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        self.host.select(tab, model, motion)
    }

    /// Pushes live memory readouts through `LiveBinding` leaves only.
    pub fn push_live_memory(&mut self, presentation: &MemoryPresentation) -> usize {
        self.host.push_live_memory(presentation)
    }

    /// Drains typed native actions and applies them to `model`.
    pub fn drain_and_apply_actions(&mut self, model: &mut SettingsModel) -> Vec<UiActionEvent> {
        self.host.drain_and_apply_actions(model)
    }

    /// Focus order derived from the latest laid-out tree.
    pub fn focus_order(&self) -> Vec<NodeKey> {
        self.host.focus_order()
    }

    /// Invariants observed by the latest commit.
    pub fn invariants(&self) -> &[InvariantViolation] {
        self.host.invariants()
    }

    /// Closes the panel and tears down every backend handle and live leaf, returning
    /// `(backend_handle_count, backend_live_handle_count)` after teardown (both `0`).
    pub fn teardown(mut self) -> (usize, usize) {
        objc_guard("glance-ui-native.settings_panel.teardown", (), || {
            self.close_panel()
        });
        self.host.teardown_handles();
        (self.host.handle_count(), self.host.live_handle_count())
    }

    fn close_panel(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        objc_guard("glance-ui-native.settings_panel.close", (), || {
            self.panel.close();
        });
    }
}

impl Drop for NativeSettingsPanel {
    fn drop(&mut self) {
        objc_guard("glance-ui-native.settings_panel.drop", (), || {
            self.close_panel();
            self.host.teardown_handles();
        });
    }
}
