//! Thin macOS non-activating `NSPanel` host for the declarative native Notch surface.
//!
//! The panel owns one [`NativeNotchHost<LayerBackend>`], attaches the backend's root `CALayer`
//! to the panel's layer-backed content view, and never activates the application or makes itself
//! key. There is no Metal device or `CAMetalLayer` anywhere on this path, and no pointer polling
//! timer: hit-testing is delegated to the host's laid-out tree on demand.

#![cfg(target_os = "macos")]

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBackingStoreType, NSPanel, NSWindowCollectionBehavior, NSWindowLevel, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use glance_core::platform::PlatformEvent;
use glance_core::ui::{InvariantViolation, NodeKey, NotchViewInput};
use glance_design::geometry::{Point, Size};
use glance_design::motion::MotionContext;

use crate::macos::{LayerBackend, objc_guard};
use crate::notch_host::{NativeNotchHost, notch_viewport};
use crate::runtime::CommitReport;

/// Default window level for the native Notch panel (above status items at 25).
pub const NATIVE_NOTCH_PANEL_LEVEL: i32 = 27;

/// Non-activating borderless `NSPanel` hosting the native Notch layer tree.
pub struct NativeNotchPanel {
    panel: Retained<NSPanel>,
    host: NativeNotchHost<LayerBackend>,
    viewport: Size,
    layer_attached: bool,
    closed: bool,
}

impl NativeNotchPanel {
    /// Creates a borderless non-activating panel at level [`NATIVE_NOTCH_PANEL_LEVEL`] (or
    /// `shadow_level` when supplied), mounts `input` into a [`LayerBackend`], and attaches the
    /// backend's root `CALayer` to the panel's layer-backed content view.
    ///
    /// The panel is created off-screen and is not ordered front; call [`Self::order_front`] to
    /// present it without activating the application or making it key.
    pub fn new(
        mtm: MainThreadMarker,
        input: &NotchViewInput<'_>,
        motion: &MotionContext,
        shadow_level: Option<i32>,
    ) -> Option<Self> {
        objc_guard("glance-ui-native.notch_panel.new", None, || {
            let viewport = notch_viewport(input.phase);
            let width = f64::from(viewport.width);
            let height = f64::from(viewport.height);
            if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
                return None;
            }
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
            let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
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
            // not release it when the panel closes.
            unsafe {
                panel.setReleasedWhenClosed(false);
            }
            panel.setLevel(shadow_level.unwrap_or(NATIVE_NOTCH_PANEL_LEVEL) as NSWindowLevel);
            panel.setHidesOnDeactivate(false);
            panel.setOpaque(false);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );

            let host = NativeNotchHost::build(LayerBackend::new(), input, motion);
            let mut this = Self {
                panel,
                host,
                viewport,
                layer_attached: false,
                closed: false,
            };
            this.attach_root_layer();
            Some(this)
        })
    }

    /// Underlying non-activating panel.
    pub fn panel(&self) -> &NSPanel {
        &self.panel
    }

    /// The owned native Notch host.
    pub fn host(&self) -> &NativeNotchHost<LayerBackend> {
        &self.host
    }

    /// Mutable access to the owned native Notch host.
    pub fn host_mut(&mut self) -> &mut NativeNotchHost<LayerBackend> {
        &mut self.host
    }

    /// Orders the panel front without activating the application or making it key.
    pub fn order_front(&self) {
        self.panel.orderFrontRegardless();
    }

    /// Applies a diffed view revision to the mounted Notch view.
    pub fn apply(
        &mut self,
        revision: u64,
        input: &NotchViewInput<'_>,
        motion: &MotionContext,
    ) -> CommitReport {
        let report = self.host.apply(revision, input, motion);
        self.attach_root_layer();
        let viewport = notch_viewport(input.phase);
        if viewport != self.viewport {
            self.viewport = viewport;
            let width = f64::from(viewport.width);
            let height = f64::from(viewport.height);
            if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
                self.panel.setContentSize(NSSize::new(width, height));
            }
        }
        report
    }

    /// Pushes compact-pill live values through the host's live leaves only.
    pub fn push_compact_live(&mut self, time_text: &str, synth_bars: [f32; 3]) -> usize {
        self.host.push_compact_live(time_text, synth_bars)
    }

    /// Pushes expanded-media live values through the host's live leaves only.
    pub fn push_media_live(&mut self, elapsed: &str, remaining: &str, progress: f32) -> usize {
        self.host.push_media_live(elapsed, remaining, progress)
    }

    /// Delegates point hit-testing to the host's exact concave silhouette.
    pub fn hit_test(&self, point: Point) -> Option<&NodeKey> {
        self.host.hit_test(point)
    }

    /// Drains typed native actions mapped to [`PlatformEvent`]s.
    pub fn drain_events(&mut self) -> Vec<PlatformEvent> {
        self.host.drain_events()
    }

    /// Invariants observed by the latest commit/apply.
    pub fn invariants(&self) -> &[InvariantViolation] {
        self.host.invariants()
    }

    /// Closes the panel and tears down every backend handle and live leaf, returning
    /// `(backend_handle_count, backend_live_handle_count)` after teardown (both `0`).
    pub fn teardown(mut self) -> (usize, usize) {
        objc_guard("glance-ui-native.notch_panel.teardown", (), || {
            self.close_panel()
        });
        self.host.teardown_handles();
        (self.host.handle_count(), self.host.live_handle_count())
    }

    fn attach_root_layer(&mut self) {
        if self.layer_attached {
            return;
        }
        objc_guard("glance-ui-native.notch_panel.attach_layer", (), || {
            let Some(content_view) = self.panel.contentView() else {
                return;
            };
            content_view.setWantsLayer(true);
            let Some(root_layer) = self.host.backend().root_layer() else {
                return;
            };
            if let Some(content_layer) = content_view.layer() {
                content_layer.addSublayer(root_layer);
            } else {
                content_view.setLayer(Some(root_layer));
            }
            content_view.setNeedsDisplay(true);
            self.layer_attached = true;
        });
    }

    fn close_panel(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        objc_guard("glance-ui-native.notch_panel.close", (), || {
            self.panel.close();
        });
    }
}

impl Drop for NativeNotchPanel {
    fn drop(&mut self) {
        objc_guard("glance-ui-native.notch_panel.drop", (), || {
            self.close_panel();
            self.host.teardown_handles();
        });
    }
}
