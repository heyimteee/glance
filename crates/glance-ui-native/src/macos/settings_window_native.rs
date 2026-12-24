//! Thin macOS non-activating `NSPanel` host for the declarative native Settings surface.
//!
//! The panel owns one [`NativeSettingsHost<AppKitBackend>`], attaches its root `NSView` to the
//! panel's content view, relayouts through Taffy on every resize and never activates the
//! application or makes itself key. There is no Metal device, `CAMetalLayer`, Auto Layout
//! constraint, manual view frame or forced layout pass on this path.

#![cfg(target_os = "macos")]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;

use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSPanel, NSScreen, NSWindow, NSWindowDelegate, NSWindowLevel,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use glance_core::display::Rect as CoreRect;
use glance_core::platform::SettingsTab;
use glance_core::settings::{MemoryPresentation, SettingsModel};
use glance_core::settings_geometry::{
    SETTINGS_WINDOW_DEFAULT_HEIGHT, SETTINGS_WINDOW_DEFAULT_WIDTH, SETTINGS_WINDOW_MIN_HEIGHT,
    SETTINGS_WINDOW_MIN_WIDTH, restored_settings_window_frame,
};
use glance_core::ui::{InvariantViolation, NodeKey, UiActionEvent};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;

use crate::macos::AppKitBackend;
use crate::macos::objc_guard;
use crate::runtime::CommitReport;
use crate::settings_host::NativeSettingsHost;

/// Last panel frame (screen coordinates), used to restore the last size and position.
static SAVED_FRAME: Mutex<Option<CoreRect>> = Mutex::new(None);

struct PanelState {
    host: NativeSettingsHost<AppKitBackend>,
    model: SettingsModel,
    motion: MotionContext,
    sync_revision: u64,
    closed: bool,
}

impl PanelState {
    fn relayout(&mut self, viewport: Size) -> CommitReport {
        let state = self;
        state.host.resize(viewport, &state.model, &state.motion)
    }

    fn appearance_changed(&mut self) -> CommitReport {
        let state = self;
        state.host.appearance_changed(&state.model, &state.motion)
    }
}

struct PanelDelegateIvars {
    state: Rc<RefCell<PanelState>>,
    on_close: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceNativeSettingsPanelDelegate"]
    #[ivars = PanelDelegateIvars]
    struct PanelDelegate;

    unsafe impl NSObjectProtocol for PanelDelegate {}

    unsafe impl NSWindowDelegate for PanelDelegate {
        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, notification: &NSNotification) {
            objc_guard("glance-ui-native.settings_panel.resize", (), || {
                let Some(viewport) = window_content_size(notification) else {
                    return;
                };
                save_frame_from_notification(notification);
                let state = Rc::clone(&self.ivars().state);
                let Ok(mut state) = state.try_borrow_mut() else {
                    return;
                };
                if state.host.viewport() != viewport {
                    let _ = state.relayout(viewport);
                }
            });
        }

        #[unsafe(method(windowDidMove:))]
        fn window_did_move(&self, notification: &NSNotification) {
            objc_guard("glance-ui-native.settings_panel.move", (), || {
                save_frame_from_notification(notification);
            });
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, notification: &NSNotification) {
            objc_guard("glance-ui-native.settings_panel.close", (), || {
                save_frame_from_notification(notification);
                let should_notify = {
                    let Ok(mut state) = self.ivars().state.try_borrow_mut() else {
                        return;
                    };
                    if state.closed {
                        false
                    } else {
                        state.closed = true;
                        true
                    }
                };
                if should_notify && let Some(on_close) = self.ivars().on_close.borrow_mut().take() {
                    on_close();
                }
            });
        }
    }
);

impl PanelDelegate {
    fn new(
        mtm: MainThreadMarker,
        state: Rc<RefCell<PanelState>>,
        on_close: Option<Box<dyn Fn()>>,
    ) -> objc2::rc::Retained<Self> {
        let this = mtm.alloc().set_ivars(PanelDelegateIvars {
            state,
            on_close: RefCell::new(on_close),
        });
        // SAFETY: `GlanceNativeSettingsPanelDelegate` inherits `NSObject`; the ivars were
        // initialized on the main thread and `init` is the designated superclass initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn window_from_notification(
    notification: &NSNotification,
) -> Option<objc2::rc::Retained<AnyObject>> {
    notification.object()
}

fn window_content_size(notification: &NSNotification) -> Option<Size> {
    let object = window_from_notification(notification)?;
    let window = object.downcast_ref::<NSWindow>()?;
    let rect = window.contentRectForFrameRect(window.frame());
    Some(Size::new(rect.size.width as f32, rect.size.height as f32))
}

fn save_frame_from_notification(notification: &NSNotification) {
    let Some(object) = window_from_notification(notification) else {
        return;
    };
    let Some(window) = object.downcast_ref::<NSWindow>() else {
        return;
    };
    let frame = window.frame();
    save_window_frame(CoreRect::new(
        frame.origin.x as f32,
        frame.origin.y as f32,
        frame.size.width as f32,
        frame.size.height as f32,
    ));
}

fn save_window_frame(frame: CoreRect) {
    if frame.x.is_finite()
        && frame.y.is_finite()
        && frame.width.is_finite()
        && frame.height.is_finite()
        && frame.width > 0.0
        && frame.height > 0.0
        && let Ok(mut saved) = SAVED_FRAME.lock()
    {
        *saved = Some(frame);
    }
}

fn saved_window_frame() -> Option<CoreRect> {
    SAVED_FRAME.lock().ok().and_then(|saved| *saved)
}

fn preferred_visible_frame(mtm: MainThreadMarker) -> Option<CoreRect> {
    let screens = NSScreen::screens(mtm);
    for screen in screens.to_vec() {
        // The notched built-in display reports a top safe-area inset; prefer it.
        if screen.safeAreaInsets().top > 0.0 {
            return Some(visible_frame_rect(screen.visibleFrame()));
        }
    }
    NSScreen::mainScreen(mtm).map(|screen| visible_frame_rect(screen.visibleFrame()))
}

fn visible_frame_rect(rect: NSRect) -> CoreRect {
    CoreRect::new(
        rect.origin.x as f32,
        rect.origin.y as f32,
        rect.size.width as f32,
        rect.size.height as f32,
    )
}

/// Non-activating `NSPanel` hosting the native Settings view tree.
pub struct NativeSettingsPanel {
    panel: objc2::rc::Retained<NSPanel>,
    delegate: Option<objc2::rc::Retained<PanelDelegate>>,
    state: Rc<RefCell<PanelState>>,
}

impl NativeSettingsPanel {
    /// Opens the panel at the approved 720x620 default, restoring the last saved size and
    /// position when it still fits the preferred screen's visible frame.
    pub fn open(
        mtm: MainThreadMarker,
        model: &SettingsModel,
        motion: &MotionContext,
        shadow_level: Option<i32>,
    ) -> Option<Self> {
        Self::open_with_close(mtm, model, motion, shadow_level, None)
    }

    /// [`Self::open`] with a close notification callback for the product controller.
    pub fn open_with_close(
        mtm: MainThreadMarker,
        model: &SettingsModel,
        motion: &MotionContext,
        shadow_level: Option<i32>,
        on_close: Option<Box<dyn Fn()>>,
    ) -> Option<Self> {
        let visible = preferred_visible_frame(mtm).unwrap_or(CoreRect::new(
            0.0,
            0.0,
            SETTINGS_WINDOW_DEFAULT_WIDTH,
            SETTINGS_WINDOW_DEFAULT_HEIGHT,
        ));
        let restored = restored_settings_window_frame(saved_window_frame(), visible);
        save_window_frame(restored);
        Self::create(
            mtm,
            Size::new(restored.width, restored.height),
            Some(NSPoint::new(restored.x as f64, restored.y as f64)),
            model,
            motion,
            shadow_level,
            on_close,
        )
    }

    /// Creates a non-activating `.titled` + `.resizable` panel at `viewport`, mounts `model`'s
    /// active tab into an [`AppKitBackend`], attaches the root view to the panel content view and
    /// orders the panel front without activating the app or making it key.
    pub fn new(
        mtm: MainThreadMarker,
        viewport: Size,
        model: &SettingsModel,
        motion: &MotionContext,
        shadow_level: Option<i32>,
    ) -> Option<Self> {
        Self::create(mtm, viewport, None, model, motion, shadow_level, None)
    }

    fn create(
        mtm: MainThreadMarker,
        viewport: Size,
        origin: Option<NSPoint>,
        model: &SettingsModel,
        motion: &MotionContext,
        shadow_level: Option<i32>,
        on_close: Option<Box<dyn Fn()>>,
    ) -> Option<Self> {
        objc_guard("glance-ui-native.settings_panel.new", None, || {
            let width = f64::from(viewport.width);
            let height = f64::from(viewport.height);
            if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
                return None;
            }
            let frame = NSRect::new(
                origin.unwrap_or(NSPoint::new(0.0, 0.0)),
                NSSize::new(width, height),
            );
            let style = NSWindowStyleMask::NonactivatingPanel
                | NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView;
            // `mtm` proves main-thread execution; `frame` is finite and positive and `NSPanel`
            // is allocated on the main thread with buffered backing and deferred = false.
            let panel: objc2::rc::Retained<NSPanel> =
                NSPanel::initWithContentRect_styleMask_backing_defer(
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
            panel.setTitle(&NSString::from_str("Glance Settings"));
            panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
            panel.setTitlebarAppearsTransparent(true);
            panel.setMinSize(NSSize::new(
                f64::from(SETTINGS_WINDOW_MIN_WIDTH),
                f64::from(SETTINGS_WINDOW_MIN_HEIGHT),
            ));
            if let Some(level) = shadow_level {
                panel.setLevel(level as NSWindowLevel);
                panel.setIgnoresMouseEvents(true);
            }

            let host = NativeSettingsHost::build(AppKitBackend::new(mtm), viewport, model, motion);
            let state = Rc::new(RefCell::new(PanelState {
                host,
                model: model.clone(),
                motion: *motion,
                sync_revision: 0,
                closed: false,
            }));
            // System appearance changes arrive through the backend root view's AppKit
            // `viewDidChangeEffectiveAppearance` hook and re-run layout + invariants.
            let weak = Rc::downgrade(&state);
            state
                .borrow_mut()
                .host
                .backend_mut()
                .set_appearance_callback(Some(Box::new(move || {
                    if let Some(state) = weak.upgrade()
                        && let Ok(mut state) = state.try_borrow_mut()
                        && !state.closed
                    {
                        let _ = state.appearance_changed();
                    }
                })));
            {
                let state_ref = state.borrow();
                if let Some(root_view) = state_ref.host.backend().root_view()
                    && let Some(content_view) = panel.contentView()
                {
                    content_view.addSubview(root_view);
                }
            }

            let delegate = PanelDelegate::new(mtm, Rc::clone(&state), on_close);
            panel.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            // Non-activating presentation: order front without `NSApp.activate` or
            // `makeKeyWindow`.
            panel.orderFrontRegardless();

            {
                let mut state_mut = state.borrow_mut();
                let state_mut = &mut *state_mut;
                let _ = state_mut
                    .host
                    .first_frame(&state_mut.model, &state_mut.motion);
            }
            Some(Self {
                panel,
                delegate: Some(delegate),
                state,
            })
        })
    }

    /// Underlying non-activating panel.
    pub fn panel(&self) -> &NSPanel {
        &self.panel
    }

    /// The owned native Settings host (shared with the panel's resize delegate).
    pub fn host(&self) -> std::cell::Ref<'_, NativeSettingsHost<AppKitBackend>> {
        std::cell::Ref::map(self.state.borrow(), |state| &state.host)
    }

    /// Mutable access to the owned native Settings host.
    pub fn host_mut(&mut self) -> std::cell::RefMut<'_, NativeSettingsHost<AppKitBackend>> {
        std::cell::RefMut::map(self.state.borrow_mut(), |state| &mut state.host)
    }

    /// Whether the panel's close button (or a close request) has closed the panel.
    pub fn is_closed(&self) -> bool {
        self.state.borrow().closed
    }

    /// Synchronizes a model revision: switches pages when the model's active tab changed and
    /// otherwise applies the revision as a minimal diff.
    pub fn sync(&mut self, model: &SettingsModel, motion: &MotionContext) -> CommitReport {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.model = model.clone();
        state.motion = *motion;
        if state.host.active_tab() != model.active_tab() {
            state.host.select(model.active_tab(), model, motion)
        } else {
            // Product sync builds a fresh model whose internal revision can repeat after a
            // config change; keep a monotonic sync revision so a changed config is never
            // mistaken for the same no-op revision.
            state.sync_revision = state.sync_revision.wrapping_add(1).max(1);
            state.host.apply(state.sync_revision, model, motion)
        }
    }

    /// Applies a diffed model revision to the mounted Settings view.
    pub fn apply(
        &mut self,
        revision: u64,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.model = model.clone();
        state.motion = *motion;
        state.host.apply(revision, model, motion)
    }

    /// Switches the mounted Settings tab cleanly.
    pub fn select(
        &mut self,
        tab: SettingsTab,
        model: &SettingsModel,
        motion: &MotionContext,
    ) -> CommitReport {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.model = model.clone();
        let _ = state.model.select_tab(tab);
        state.motion = *motion;
        state.host.select(tab, model, motion)
    }

    /// Re-reads the panel's content bounds and relayouts through Taffy.
    pub fn relayout(&mut self) -> Option<CommitReport> {
        let bounds = self.panel.contentView().map(|view| view.bounds())?;
        let viewport = Size::new(bounds.size.width as f32, bounds.size.height as f32);
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        Some(state.host.resize(viewport, &state.model, &state.motion))
    }

    /// Re-runs layout and invariants for an appearance change.
    pub fn appearance_changed(&mut self) -> CommitReport {
        let mut state = self.state.borrow_mut();
        state.appearance_changed()
    }

    /// Pushes live memory readouts through `LiveBinding` leaves only.
    pub fn push_live_memory(&mut self, presentation: &MemoryPresentation) -> usize {
        self.host_mut().push_live_memory(presentation)
    }

    /// Drains typed native actions and applies them to `model`.
    pub fn drain_and_apply_actions(&mut self, model: &mut SettingsModel) -> Vec<UiActionEvent> {
        self.host_mut().drain_and_apply_actions(model)
    }

    /// Focus order derived from the latest laid-out tree.
    pub fn focus_order(&self) -> Vec<NodeKey> {
        self.state.borrow().host.focus_order()
    }

    /// Invariants observed by the latest commit/switch/resize/appearance/first-frame check.
    pub fn invariants(&self) -> Vec<InvariantViolation> {
        self.state.borrow().host.invariants().to_vec()
    }

    /// Closes the panel and tears down every backend handle and live leaf, returning
    /// `(backend_handle_count, backend_live_handle_count)` after teardown (both `0`).
    pub fn teardown(mut self) -> (usize, usize) {
        objc_guard("glance-ui-native.settings_panel.teardown", (), || {
            self.close_panel();
        });
        self.detach_delegate();
        let mut state = self.state.borrow_mut();
        state.host.teardown_handles();
        (state.host.handle_count(), state.host.live_handle_count())
    }

    fn close_panel(&mut self) {
        if self.state.borrow().closed {
            return;
        }
        objc_guard("glance-ui-native.settings_panel.close", (), || {
            self.panel.close();
        });
        self.state.borrow_mut().closed = true;
    }

    fn detach_delegate(&mut self) {
        objc_guard("glance-ui-native.settings_panel.detach", (), || {
            self.panel.setDelegate(None);
        });
        self.delegate = None;
    }
}

impl Drop for NativeSettingsPanel {
    fn drop(&mut self) {
        objc_guard("glance-ui-native.settings_panel.drop", (), || {
            self.close_panel();
            self.detach_delegate();
            self.state.borrow_mut().host.teardown_handles();
        });
    }
}
