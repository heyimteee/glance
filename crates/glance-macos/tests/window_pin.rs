//! Native AppKit proofs for the overlay pin (#184, REG-T184-2/REG-T184-3).
//!
//! Deviation (documented, Mac-proven 2026-12-10): these scenarios used to be
//! `#[test]` unit tests in `window.rs`, but they cannot run under libtest —
//! `NSPanel` creation throws an ObjC exception on any non-main thread
//! (libtest worker and spawned threads alike; checkpoints showed the abort
//! inside `initWithContentRect:styleMask:backing:defer:`, before any pin
//! code ran), which escapes Rust as a foreign-exception SIGABRT. This binary
//! uses `harness = false` (the same pattern as `display_live.rs`) so it runs
//! on the real main thread. Assertions are unchanged from the unit-test
//! versions; the scenarios now drive the public window-number entry points
//! (`pin_overlay_first_mouse` / `overlay_first_mouse_pinned` /
//! `overlay_input_context_suppressed`) instead of the crate-private view
//! seam. The panel is created far off-screen and never ordered front or
//! made key. The `#[test]` wrappers below exist so the regression ledger
//! guard can cite these proofs by name; the executable `main` calls the
//! plain runners directly.

#[cfg(target_os = "macos")]
fn main() {
    run_pinned_panel_view_keeps_first_responder_and_suppresses_input_context();
    run_kvo_swizzled_view_is_detected_and_never_pinned();
    eprintln!(
        "window_pin OK: pinned_panel_view_keeps_first_responder_and_suppresses_input_context, kvo_swizzled_view_is_detected_and_never_pinned"
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
use objc2::rc::{Retained, autoreleasepool};
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyObject, NSObjectProtocol};
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSPanel, NSView, NSWindowStyleMask};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

#[cfg(target_os = "macos")]
define_class!(
    /// Stand-in for winit's overlay content view: a real `NSView` whose
    /// `acceptsFirstResponder` is `YES`, like production's `WinitView`.
    /// A plain `NSView` refuses first responder by default, so it cannot
    /// prove the pin preserves native first-responder delivery.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "GlanceTestWinitView"]
    struct TestWinitView;

    unsafe impl NSObjectProtocol for TestWinitView {}

    impl TestWinitView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }
    }
);

#[cfg(target_os = "macos")]
fn run_pinned_panel_view_keeps_first_responder_and_suppresses_input_context() {
    use glance_macos::window::{
        overlay_first_mouse_pinned, overlay_input_context_suppressed, pin_overlay_first_mouse,
    };

    let mtm = MainThreadMarker::new().expect("window_pin test must run on macOS main thread");
    autoreleasepool(|_| {
        let _app = NSApplication::sharedApplication(mtm);
        let panel: Retained<NSPanel> = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(-10000.0, -10000.0), NSSize::new(200.0, 100.0)),
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: `initWithFrame:` on the freshly allocated stand-in view
        // returns a retained, fully initialized instance.
        let view: Retained<TestWinitView> =
            unsafe { msg_send![mtm.alloc(), initWithFrame: NSRect::ZERO] };
        panel.setContentView(Some(&view));
        let window_number = u32::try_from(panel.windowNumber())
            .expect("created panel must have a positive window number");
        // The stand-in mimics winit before the pin: first responder yes.
        assert!(
            view.acceptsFirstResponder(),
            "stand-in must mimic WinitView acceptsFirstResponder=YES before pin"
        );
        assert!(
            pin_overlay_first_mouse(Some(window_number)),
            "pin must hold on a fresh stand-in view set into a real NSPanel"
        );
        assert!(
            overlay_first_mouse_pinned(Some(window_number)),
            "pinned view must carry the first-mouse subclass"
        );
        assert!(
            view.acceptsFirstMouse(None),
            "pinned view must accept the first mouse"
        );
        assert!(
            view.acceptsFirstResponder(),
            "pin must keep native acceptsFirstResponder=YES for Shelf keys"
        );
        // SAFETY: `inputContext` takes no arguments and returns an object
        // pointer; the pinned override returns null.
        let context: *mut AnyObject = unsafe { msg_send![&view, inputContext] };
        assert!(
            context.is_null(),
            "pinned view inputContext must be nil so no text input context activates"
        );
        assert!(
            overlay_input_context_suppressed(Some(window_number)),
            "public probe must report the pinned view's inputContext suppressed"
        );
        panel.close();
        drop(panel);
        drop(view);
    });
    // Reaching here without aborting is the dealloc proof: closing and
    // releasing the panel (dealloc at close, drop, or pool drain) raised
    // no KVO/observer exception.
}

#[cfg(target_os = "macos")]
fn run_kvo_swizzled_view_is_detected_and_never_pinned() {
    use glance_macos::window::{overlay_first_mouse_pinned, pin_overlay_first_mouse};
    use objc2::ffi::object_getClass;

    let mtm = MainThreadMarker::new().expect("window_pin test must run on macOS main thread");
    autoreleasepool(|_| {
        let _app = NSApplication::sharedApplication(mtm);
        let panel: Retained<NSPanel> = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(-10000.0, -10000.0), NSSize::new(200.0, 100.0)),
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        let view = NSView::new(mtm);
        panel.setContentView(Some(&view));
        let window_number = u32::try_from(panel.windowNumber())
            .expect("created panel must have a positive window number");
        let observer = NSView::new(mtm);
        let view_any: &AnyObject = &view;
        // Mac-proven 2026-12-10 on macOS 27.2: observing "hidden" on an
        // NSView does NOT swizzle the isa, but observing the KVO-compliant
        // "bounds" does (NSKVONotifying_NSView) — the premise this test
        // needs. ("frame" and NSObject/"description" also swizzle there.)
        let key_path = NSString::from_str("bounds");
        // SAFETY: `addObserver:forKeyPath:options:context:` with a live
        // observer, a valid key path string, no options, and a null context;
        // AppKit registers the observer and KVO-swizzles the view's isa.
        unsafe {
            let _: () = msg_send![&*view, addObserver: &*observer, forKeyPath: &*key_path, options: 0usize, context: std::ptr::null_mut::<std::ffi::c_void>()];
        }
        // SAFETY: `view_any` is a live object; only its isa pointer is read.
        let real_isa = unsafe { object_getClass(std::ptr::from_ref(view_any)) };
        assert!(!real_isa.is_null(), "live view must have a real isa");
        // SAFETY: `real_isa` is non-null and points at a registered class.
        let real_name = unsafe { &*real_isa }.name().to_bytes().to_owned();
        assert!(
            real_name.starts_with(b"NSKVONotifying_"),
            "KVO registration must swizzle the isa, got {:?}",
            String::from_utf8_lossy(&real_name)
        );
        assert!(
            !pin_overlay_first_mouse(Some(window_number)),
            "pin must refuse a KVO-swizzled view without touching its isa"
        );
        assert!(
            !overlay_first_mouse_pinned(Some(window_number)),
            "a refused pin must not install the first-mouse subclass"
        );
        // SAFETY: `view_any` is still live; only its isa pointer is read.
        let isa_after = unsafe { object_getClass(std::ptr::from_ref(view_any)) };
        assert!(
            std::ptr::eq(real_isa, isa_after),
            "a refused pin must leave the KVO isa untouched"
        );
        // SAFETY: removing exactly the observer registered above, with the
        // same key path and context, precedes releasing the view.
        unsafe {
            let _: () = msg_send![&*view, removeObserver: &*observer, forKeyPath: &*key_path, context: std::ptr::null_mut::<std::ffi::c_void>()];
        }
        drop(observer);
        drop(view);
        panel.close();
        drop(panel);
    });
}

/// REG-T184-2: see docs/regressions.md
/// REG-T184-3: see docs/regressions.md
#[cfg(target_os = "macos")]
#[test]
fn pinned_panel_view_keeps_first_responder_and_suppresses_input_context() {
    run_pinned_panel_view_keeps_first_responder_and_suppresses_input_context();
}

/// REG-T184-3: see docs/regressions.md
#[cfg(target_os = "macos")]
#[test]
fn kvo_swizzled_view_is_detected_and_never_pinned() {
    run_kvo_swizzled_view_is_detected_and_never_pinned();
}
