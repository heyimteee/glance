//! Glance-owned macOS overlay drag destination.
//!
//! Rune creates the overlay panel but installs no drag destination for overlays, so Finder
//! file drops never reached the Shelf. This module adds a transparent `NSView` above the
//! overlay content view, registers it for file URLs, maps the drag through the shared
//! [`DropLayout`], and forwards zone-explicit [`PlatformEvent`]s to the core.
//!
//! Idle cost is zero: the view has no timers, no polling, and no drawables. `hitTest:`
//! returns `nil` unless a drag session is in flight, so clicks and hover still reach Rune.

use glance_core::display::Rect;
use glance_core::drop::{DropLayout, DropTarget};

/// Converts a point in a view's bounds (AppKit bottom-up unless the view is flipped) into the
/// top-down coordinates of the expanded overlay canvas.
///
/// The panel is centered at the top edge, so a narrower dormant panel maps its local X by the
/// half-width difference; Y already starts at the top edge once flipped.
pub fn canvas_point(
    local_x: f32,
    local_y: f32,
    view_width: f32,
    view_height: f32,
    is_flipped: bool,
    layout: &DropLayout,
) -> (f32, f32) {
    let x = local_x + (layout.canvas.width - view_width) * 0.5;
    let y = if is_flipped {
        local_y
    } else {
        view_height - local_y
    };
    (x, y)
}

/// Maps an AppKit view point to the shared drop target.
pub fn target_at_view_point(
    layout: &DropLayout,
    local_x: f32,
    local_y: f32,
    view_width: f32,
    view_height: f32,
    is_flipped: bool,
) -> DropTarget {
    let (x, y) = canvas_point(
        local_x,
        local_y,
        view_width,
        view_height,
        is_flipped,
        layout,
    );
    layout.target_at(x, y)
}

/// `true` for the pasteboard types this ticket accepts (Finder file URLs).
pub fn accepts_file_drag(types: &[String]) -> bool {
    types
        .iter()
        .any(|t| t == "public.file-url" || t == "NSFilenamesPboardType")
}

/// Overlay drop layout in canvas points, exposed for native hit-testing.
pub fn expanded_layout() -> DropLayout {
    DropLayout::default()
}

/// Overlay drop view bounds helper used by native tests and installers.
pub fn shell_rect(layout: &DropLayout) -> Rect {
    layout.shell
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::Cell;
    use std::sync::Arc;

    use glance_core::drop::{DropTarget, DropZone};
    use glance_core::platform::PlatformEvent;
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObjectProtocol, ProtocolObject};
    use objc2::{
        ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    };
    use objc2_app_kit::{
        NSApplication, NSAutoresizingMaskOptions, NSDragOperation, NSDraggingDestination,
        NSDraggingInfo, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypeURL, NSView,
    };
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSURL};

    use super::{accepts_file_drag, expanded_layout, target_at_view_point};

    type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

    struct DropViewIvars {
        sink: EventSink,
        drag_active: Cell<bool>,
        last_active: Cell<bool>,
        last_zone: Cell<Option<DropZone>>,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceOverlayDropView"]
        #[ivars = DropViewIvars]
        struct GlanceOverlayDropView;

        unsafe impl NSObjectProtocol for GlanceOverlayDropView {}

        unsafe impl NSDraggingDestination for GlanceOverlayDropView {
            #[unsafe(method(draggingEntered:))]
            unsafe fn dragging_entered(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> NSDragOperation {
                self.update_drag(sender)
            }

            #[unsafe(method(draggingUpdated:))]
            unsafe fn dragging_updated(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> NSDragOperation {
                self.update_drag(sender)
            }

            #[unsafe(method(draggingExited:))]
            unsafe fn dragging_exited(
                &self,
                _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
            ) {
                self.end_drag();
            }

            #[unsafe(method(prepareForDragOperation:))]
            unsafe fn prepare_for_drag_operation(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> Bool {
                // Only explicit zones accept a drop; the neutral shell rim is a hint, not a
                // catch-all target.
                Bool::new(self.zone_at(sender).is_some())
            }

            #[unsafe(method(performDragOperation:))]
            unsafe fn perform_drag_operation(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> Bool {
                let Some(zone) = self.zone_at(sender) else {
                    self.end_drag();
                    return Bool::NO;
                };
                let paths = file_paths(sender.draggingPasteboard());
                self.ivars().drag_active.set(false);
                if paths.is_empty() {
                    self.publish(DropTarget::default());
                    return Bool::NO;
                }
                let sink = Arc::clone(&self.ivars().sink);
                sink(PlatformEvent::DropFilesDropped { zone, paths });
                self.publish(DropTarget::default());
                Bool::YES
            }

            #[unsafe(method(draggingEnded:))]
            unsafe fn dragging_ended(
                &self,
                _sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) {
                self.end_drag();
            }

            #[unsafe(method(wantsPeriodicDraggingUpdates))]
            fn wants_periodic_dragging_updates(&self) -> Bool {
                Bool::NO
            }
        }

        impl GlanceOverlayDropView {
            /// Pointer events pass through while no drag is in flight.
            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                true
            }

            #[unsafe(method(hitTest:))]
            fn hit_test(&self, point: NSPoint) -> *mut NSView {
                if !self.ivars().drag_active.get() {
                    return std::ptr::null_mut();
                }
                // SAFETY: `super` is this live `NSView` subclass on the main thread; AppKit
                // treats the returned view as autoreleased, and the hierarchy owns `self`.
                unsafe { msg_send![super(self), hitTest: point] }
            }
        }
    );

    impl GlanceOverlayDropView {
        fn new(mtm: MainThreadMarker, frame: NSRect, sink: EventSink) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(DropViewIvars {
                sink,
                drag_active: Cell::new(false),
                last_active: Cell::new(false),
                last_zone: Cell::new(None),
            });
            // SAFETY: `NSView`'s designated initializer runs on a freshly allocated subclass
            // whose ivars were initialized through `set_ivars`.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn update_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let pasteboard = sender.draggingPasteboard();
            let types: Vec<String> = pasteboard
                .types()
                .map(|types| types.to_vec().iter().map(|t| t.to_string()).collect())
                .unwrap_or_default();
            if !accepts_file_drag(&types) {
                self.end_drag();
                return NSDragOperation::None;
            }

            let target = self.target_at(sender);
            self.ivars().drag_active.set(target.active);
            self.publish(target);
            if target.active {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        fn target_at(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> DropTarget {
            let point = sender.draggingLocation();
            let local = self.convertPoint_fromView(point, None);
            let bounds = self.bounds();
            target_at_view_point(
                &expanded_layout(),
                local.x as f32,
                local.y as f32,
                bounds.size.width as f32,
                bounds.size.height as f32,
                true,
            )
        }

        fn zone_at(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Option<DropZone> {
            let types: Vec<String> = sender
                .draggingPasteboard()
                .types()
                .map(|types| types.to_vec().iter().map(|t| t.to_string()).collect())
                .unwrap_or_default();
            if !accepts_file_drag(&types) {
                return None;
            }
            self.target_at(sender).zone
        }

        fn publish(&self, target: DropTarget) {
            let ivars = self.ivars();
            if ivars.last_active.get() == target.active && ivars.last_zone.get() == target.zone {
                return;
            }
            ivars.last_active.set(target.active);
            ivars.last_zone.set(target.zone);
            let sink = Arc::clone(&ivars.sink);
            sink(PlatformEvent::DropSessionChanged {
                active: target.active,
                zone: target.zone,
            });
        }

        fn end_drag(&self) {
            self.ivars().drag_active.set(false);
            self.publish(DropTarget::default());
        }
    }

    fn file_paths(pasteboard: Retained<NSPasteboard>) -> Vec<std::path::PathBuf> {
        // SAFETY: file-URL reading runs on the main thread against a live drag pasteboard.
        let objects = unsafe {
            pasteboard.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), None)
        };
        let Some(objects) = objects else {
            return Vec::new();
        };
        objects
            .to_vec()
            .into_iter()
            .filter_map(|obj| {
                let url = obj.downcast::<NSURL>().ok()?;
                if !url.isFileURL() {
                    return None;
                }
                // SAFETY: the URL is a live file URL retained for this call.
                url.path()
                    .map(|path| std::path::PathBuf::from(path.to_string()))
            })
            .collect()
    }

    /// Installs (or replaces) Glance's transparent drop view on the overlay panel's content
    /// view. Returns `false` when the panel cannot be resolved on this thread.
    pub fn install_overlay_drop_view(window_number: Option<u32>, sink: EventSink) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(window) = window_number.and_then(|num| app.windowWithWindowNumber(num as isize))
        else {
            return false;
        };
        let Some(content) = window.contentView() else {
            return false;
        };

        // Replacing avoids duplicate destinations when on_created fires again for a panel.
        for view in content.subviews().to_vec() {
            if let Ok(old) = view.clone().downcast::<GlanceOverlayDropView>() {
                old.removeFromSuperview();
            }
        }

        let view = GlanceOverlayDropView::new(mtm, content.bounds(), sink);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // SAFETY: `NSPasteboardType*` are AppKit string constants valid for the process.
        let registered =
            unsafe { NSArray::from_slice(&[NSPasteboardTypeFileURL, NSPasteboardTypeURL]) };
        view.registerForDraggedTypes(&registered);
        content.addSubview(&view);
        true
    }
}

#[cfg(target_os = "macos")]
pub use imp::install_overlay_drop_view;

#[cfg(not(target_os = "macos"))]
pub fn install_overlay_drop_view(
    _window_number: Option<u32>,
    _sink: std::sync::Arc<dyn Fn(glance_core::platform::PlatformEvent) + Send + Sync>,
) -> bool {
    false
}
