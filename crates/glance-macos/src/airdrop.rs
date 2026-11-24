//! Strictly lazy native macOS AirDrop & System Share (`NSSharingService` /
//! `NSSharingServicePicker`) adapter with RAII delegate & security-scoped URL teardown.
//!
//! Memory & speed invariants:
//! - Zero startup discovery: never calls `NSSharingService::sharingServicesForItems` and
//!   never queries or retains any `NSImage` / `tiffRepresentation` sharing icons.
//! - Instantiates `NSSharingService` / `NSSharingServicePicker` and `GlanceSharingDelegate`
//!   strictly on explicit share invocation on the macOS main thread.
//! - Retains security-scoped `NSURL` access guards (`SecurityScopedAccess`) strictly while
//!   the share session is active and releases all delegates, service/picker handles, and
//!   security-scoped URLs unconditionally on completion, cancellation, error, or drop.

/// Classifies an Objective-C `NSError` domain + code pair to distinguish user-cancelled
/// AirDrop / Share dismissals from genuine share errors.
pub fn is_user_cancelled_error(domain: &str, code: isize) -> bool {
    // Cocoa `NSUserCancelledError` (3072) or Carbon `userCanceledErr` (-128).
    (domain == "NSCocoaErrorDomain" && code == 3072)
        || (domain == "NSOSStatusErrorDomain" && code == -128)
}

/// Converts an optional top-down Rune anchor point inside a window of `view_size` into
/// `NSView` bounds coordinates `(x, y, w, h, prefer_max_y_edge)`.
///
/// When `is_flipped` is `false` (standard AppKit bottom-up `NSView`), Y is flipped against
/// `view_size.1` and the picker opens downward from `NSRectEdge::MinY`; when `is_flipped` is
/// `true`, Y is preserved and the picker opens downward from `NSRectEdge::MaxY`.
pub fn anchor_rect_in_view(
    anchor: Option<(f32, f32)>,
    view_size: (f64, f64),
    is_flipped: bool,
) -> (f64, f64, f64, f64, bool) {
    let w = view_size.0.max(1.0);
    let h = view_size.1.max(1.0);
    let (vx, vy) = match anchor {
        Some((ax, ay)) => {
            let x = f64::from(ax).clamp(1.0, (w - 1.0).max(1.0));
            let raw_y = if is_flipped {
                f64::from(ay)
            } else {
                h - f64::from(ay)
            };
            let y = raw_y.clamp(1.0, (h - 1.0).max(1.0));
            (x, y)
        }
        None => {
            let x = w * 0.5;
            let y = if is_flipped {
                (h - 16.0).max(1.0)
            } else {
                16.0_f64.min((h - 1.0).max(1.0))
            };
            (x, y)
        }
    };
    (vx, vy, 1.0, 1.0, is_flipped)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::fs;
    use std::path::Path;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::sync::Arc;

    use glance_core::platform::PlatformEvent;
    use glance_core::share::{ShareAnchor, ShareFileSpec, ShareTarget};
    use glance_core::shelf::{decode_base64, normalize_path};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    };
    use objc2_app_kit::{
        NSApplication, NSSharingContentScope, NSSharingService, NSSharingServiceDelegate,
        NSSharingServiceNameSendViaAirDrop, NSSharingServicePicker, NSSharingServicePickerDelegate,
        NSView, NSWindow,
    };
    use objc2_foundation::{
        NSArray, NSError, NSObject, NSPoint, NSRect, NSRectEdge, NSSize, NSString, NSURL,
    };

    use super::{anchor_rect_in_view, is_user_cancelled_error};
    use crate::shelf::{SecurityScopedAccess, resolve_security_scoped_bookmark};

    type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

    enum ShareFinish {
        Completed,
        Cancelled,
        Failed(String),
    }

    struct ActiveNativeSession {
        session_id: u64,
        /// Retained delegate (AppKit holds only weak references via `setDelegate:`).
        _delegate: Retained<GlanceSharingDelegate>,
        service: Option<Retained<NSSharingService>>,
        picker: Option<Retained<NSSharingServicePicker>>,
        /// RAII security-scoped URL access guards released unconditionally on teardown.
        scoped_guards: Vec<SecurityScopedAccess>,
    }

    impl ActiveNativeSession {
        fn teardown(mut self, close_picker: bool) {
            if let Some(picker) = self.picker.take() {
                picker.setDelegate(None);
                if close_picker {
                    picker.close();
                }
            }
            if let Some(service) = self.service.take() {
                service.setDelegate(None);
            }
            self.scoped_guards.clear();
        }
    }

    impl Drop for ActiveNativeSession {
        fn drop(&mut self) {
            if let Some(picker) = self.picker.take() {
                picker.setDelegate(None);
            }
            if let Some(service) = self.service.take() {
                service.setDelegate(None);
            }
            self.scoped_guards.clear();
        }
    }

    struct DelegateIvars {
        session_id: u64,
        anchor_window: Option<Retained<NSWindow>>,
        active: Rc<RefCell<Option<ActiveNativeSession>>>,
        sink: EventSink,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceSharingDelegate"]
        #[ivars = DelegateIvars]
        struct GlanceSharingDelegate;

        unsafe impl NSObjectProtocol for GlanceSharingDelegate {}

        unsafe impl NSSharingServiceDelegate for GlanceSharingDelegate {
            #[unsafe(method(sharingService:willShareItems:))]
            unsafe fn sharing_service_will_share_items(
                &self,
                _sharing_service: &NSSharingService,
                _items: &NSArray,
            ) {
                // Close fence and security-scoped URLs are already active before `performWithItems`.
            }

            #[unsafe(method(sharingService:didShareItems:))]
            unsafe fn sharing_service_did_share_items(
                &self,
                _sharing_service: &NSSharingService,
                _items: &NSArray,
            ) {
                self.finish_session(ShareFinish::Completed);
            }

            #[unsafe(method(sharingService:didFailToShareItems:error:))]
            unsafe fn sharing_service_did_fail_to_share_items_error(
                &self,
                _sharing_service: &NSSharingService,
                _items: &NSArray,
                error: &NSError,
            ) {
                let domain = error.domain().to_string();
                let code = error.code();
                let finish = if is_user_cancelled_error(&domain, code) {
                    ShareFinish::Cancelled
                } else {
                    ShareFinish::Failed(error.localizedDescription().to_string())
                };
                self.finish_session(finish);
            }

            #[unsafe(method_id(sharingService:sourceWindowForShareItems:sharingContentScope:))]
            unsafe fn sharing_service_source_window(
                &self,
                _sharing_service: &NSSharingService,
                _items: &NSArray,
                sharing_content_scope: NonNull<NSSharingContentScope>,
            ) -> Option<Retained<NSWindow>> {
                // SAFETY: AppKit passes a valid writable out-pointer for `NSSharingContentScope`.
                unsafe {
                    *sharing_content_scope.as_ptr() = NSSharingContentScope::Item;
                }
                self.ivars().anchor_window.clone()
            }
        }

        unsafe impl NSSharingServicePickerDelegate for GlanceSharingDelegate {
            #[unsafe(method_id(sharingServicePicker:delegateForSharingService:))]
            fn sharing_service_picker_delegate_for_sharing_service(
                &self,
                _sharing_service_picker: &NSSharingServicePicker,
                _sharing_service: &NSSharingService,
            ) -> Option<Retained<ProtocolObject<dyn NSSharingServiceDelegate>>> {
                Some(ProtocolObject::from_retained(self.retain()))
            }

            #[unsafe(method(sharingServicePicker:didChooseSharingService:))]
            fn sharing_service_picker_did_choose_sharing_service(
                &self,
                _sharing_service_picker: &NSSharingServicePicker,
                service: Option<&NSSharingService>,
            ) {
                if let Some(svc) = service {
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if let Ok(mut guard) = self.ivars().active.try_borrow_mut()
                            && let Some(sess) = guard.as_mut()
                            && sess.session_id == self.ivars().session_id
                        {
                            // Picker finished; drop picker immediately while keeping service +
                            // security-scoped guards alive until the chosen service completes.
                            if let Some(old_picker) = sess.picker.take() {
                                old_picker.setDelegate(None);
                            }
                            svc.setDelegate(Some(ProtocolObject::from_ref(self)));
                            sess.service = Some(svc.retain());
                        }
                    }))
                    .is_err()
                    {
                        // Never unwind across the Objective-C FFI boundary.
                    }
                } else {
                    // User dismissed the Share picker without selecting a service.
                    self.finish_session(ShareFinish::Cancelled);
                }
            }
        }
    );

    impl GlanceSharingDelegate {
        fn new(
            mtm: MainThreadMarker,
            session_id: u64,
            anchor_window: Option<Retained<NSWindow>>,
            active: Rc<RefCell<Option<ActiveNativeSession>>>,
            sink: EventSink,
        ) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(DelegateIvars {
                session_id,
                anchor_window,
                active,
                sink,
            });
            // SAFETY: `NSObject`'s designated initializer `init` is valid on a freshly allocated
            // `GlanceSharingDelegate` whose ivars were initialized via `set_ivars`.
            unsafe { msg_send![super(this), init] }
        }

        fn finish_session(&self, finish: ShareFinish) {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let session_id = self.ivars().session_id;
                let sink = Arc::clone(&self.ivars().sink);

                // Extract & drop session strictly before invoking `sink` so re-entrant share
                // calls never conflict with `RefCell` borrows and all native handles release
                // unconditionally.
                let matched = {
                    let Ok(mut guard) = self.ivars().active.try_borrow_mut() else {
                        return;
                    };
                    if guard.as_ref().is_some_and(|s| s.session_id == session_id) {
                        guard.take()
                    } else {
                        None
                    }
                };

                let Some(session) = matched else {
                    return;
                };
                session.teardown(false);

                let event = match finish {
                    ShareFinish::Completed => PlatformEvent::ShareCompleted { session_id },
                    ShareFinish::Cancelled => PlatformEvent::ShareCancelled { session_id },
                    ShareFinish::Failed(reason) => {
                        PlatformEvent::ShareFailed { session_id, reason }
                    }
                };
                sink(event);
            }))
            .is_err()
            {
                // Never unwind across the Objective-C FFI boundary.
            }
        }
    }

    fn resolve_share_urls(
        items: &[ShareFileSpec],
    ) -> (Vec<Retained<NSURL>>, Vec<SecurityScopedAccess>) {
        let mut urls = Vec::with_capacity(items.len());
        let mut guards = Vec::new();

        for spec in items {
            if let Some(bm_bytes) = spec.bookmark_b64.as_deref().and_then(decode_base64)
                && let Ok(resolved) = resolve_security_scoped_bookmark(&bm_bytes)
                && resolved.path.exists()
            {
                urls.push(resolved.access.url().retain());
                guards.push(resolved.access);
                continue;
            }

            if spec.path.exists() {
                let canonical =
                    fs::canonicalize(&spec.path).unwrap_or_else(|_| normalize_path(&spec.path));
                let s = canonical.to_string_lossy();
                urls.push(NSURL::fileURLWithPath(&NSString::from_str(&s)));
            }
        }

        (urls, guards)
    }

    fn urls_to_any_array(urls: &[Retained<NSURL>]) -> Retained<NSArray<AnyObject>> {
        let refs: Vec<&AnyObject> = urls.iter().map(|u| -> &AnyObject { u }).collect();
        NSArray::from_slice(&refs)
    }

    fn resolve_anchor_window_and_view(
        mtm: MainThreadMarker,
        window_number: Option<u32>,
    ) -> Option<(Retained<NSWindow>, Retained<NSView>)> {
        let app = NSApplication::sharedApplication(mtm);
        let win = window_number
            .and_then(|num| app.windowWithWindowNumber(num as isize))
            .or_else(|| app.keyWindow())?;
        let view = win.contentView()?;
        Some((win, view))
    }

    /// Main-thread RAII controller for strictly lazy macOS AirDrop & System Share sessions.
    ///
    /// Performs zero AppKit queries on construction and holds zero references when idle.
    pub struct LazyShareController {
        mtm: MainThreadMarker,
        sink: EventSink,
        active: Rc<RefCell<Option<ActiveNativeSession>>>,
    }

    impl LazyShareController {
        pub fn new(mtm: MainThreadMarker, sink: EventSink) -> Self {
            Self {
                mtm,
                sink,
                active: Rc::new(RefCell::new(None)),
            }
        }

        pub fn has_active_session(&self) -> bool {
            self.active.borrow().is_some()
        }

        pub fn active_scoped_guard_count(&self) -> usize {
            self.active
                .borrow()
                .as_ref()
                .map_or(0, |s| s.scoped_guards.len())
        }

        /// Lazily starts a native macOS AirDrop (`NSSharingServiceNameSendViaAirDrop`) or
        /// System Share (`NSSharingServicePicker`) session for `items`.
        ///
        /// If another session is active, tears it down cleanly first (detaching weak delegates
        /// and releasing security-scoped access guards).
        pub fn share_items(
            &mut self,
            session_id: u64,
            target: ShareTarget,
            items: &[ShareFileSpec],
            anchor: Option<ShareAnchor>,
            overlay_window_number: Option<u32>,
        ) {
            self.clear_active_session(true);

            let (urls, scoped_guards) = resolve_share_urls(items);
            if urls.is_empty() {
                drop(scoped_guards);
                (self.sink)(PlatformEvent::ShareFailed {
                    session_id,
                    reason: String::from("No accessible files to share"),
                });
                return;
            }

            let ns_items = urls_to_any_array(&urls);
            let anchor_target = resolve_anchor_window_and_view(self.mtm, overlay_window_number);
            let anchor_window = anchor_target.as_ref().map(|(w, _)| w.clone());

            match target {
                ShareTarget::AirDrop => {
                    // SAFETY: `NSSharingServiceNameSendViaAirDrop` is a static AppKit symbol.
                    let airdrop = unsafe {
                        NSSharingService::sharingServiceNamed(NSSharingServiceNameSendViaAirDrop)
                    };
                    if let Some(service) = airdrop {
                        // SAFETY: `ns_items` contains valid `NSURL` objects conforming to
                        // `NSPasteboardWriting`.
                        let can_perform = unsafe { service.canPerformWithItems(Some(&ns_items)) };
                        if can_perform {
                            let delegate = GlanceSharingDelegate::new(
                                self.mtm,
                                session_id,
                                anchor_window,
                                Rc::clone(&self.active),
                                Arc::clone(&self.sink),
                            );
                            service.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
                            *self.active.borrow_mut() = Some(ActiveNativeSession {
                                session_id,
                                _delegate: delegate,
                                service: Some(service.clone()),
                                picker: None,
                                scoped_guards,
                            });
                            // SAFETY: `ns_items` contains valid file `NSURL` objects on the main thread.
                            unsafe {
                                service.performWithItems(&ns_items);
                            }
                            return;
                        }
                    }

                    // Fallback to `NSSharingServicePicker` if direct AirDrop is unavailable.
                    self.present_picker(
                        session_id,
                        &ns_items,
                        anchor,
                        anchor_target,
                        scoped_guards,
                        "AirDrop is unavailable for these items",
                    );
                }
                ShareTarget::SystemShare => {
                    self.present_picker(
                        session_id,
                        &ns_items,
                        anchor,
                        anchor_target,
                        scoped_guards,
                        "Share sheet anchor view unavailable",
                    );
                }
            }
        }

        /// Cancels and tears down the active native sharing session if it matches `session_id`
        /// (or unconditionally when `session_id` is `None`).
        pub fn cancel_session(&mut self, session_id: Option<u64>) {
            let taken = {
                let mut guard = self.active.borrow_mut();
                match (session_id, guard.as_ref()) {
                    (Some(id), Some(active)) if active.session_id == id => guard.take(),
                    (None, Some(_)) => guard.take(),
                    _ => None,
                }
            };
            if let Some(session) = taken {
                session.teardown(true);
            }
        }

        fn clear_active_session(&mut self, close_picker: bool) {
            let taken = self.active.borrow_mut().take();
            if let Some(session) = taken {
                session.teardown(close_picker);
            }
        }

        fn present_picker(
            &mut self,
            session_id: u64,
            ns_items: &NSArray<AnyObject>,
            anchor: Option<ShareAnchor>,
            anchor_target: Option<(Retained<NSWindow>, Retained<NSView>)>,
            scoped_guards: Vec<SecurityScopedAccess>,
            unavailable_reason: &str,
        ) {
            let Some((win, view)) = anchor_target else {
                drop(scoped_guards);
                (self.sink)(PlatformEvent::ShareFailed {
                    session_id,
                    reason: String::from(unavailable_reason),
                });
                return;
            };

            let bounds = view.bounds();
            let (rx, ry, rw, rh, prefer_max_y) = anchor_rect_in_view(
                anchor.map(|a| (a.x, a.y)),
                (bounds.size.width, bounds.size.height),
                view.isFlipped(),
            );
            let rect = NSRect::new(NSPoint::new(rx, ry), NSSize::new(rw, rh));
            let edge = if prefer_max_y {
                NSRectEdge::MaxY
            } else {
                NSRectEdge::MinY
            };

            // SAFETY: `ns_items` contains valid `NSURL` objects on the main thread.
            let picker = unsafe {
                NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), ns_items)
            };
            let delegate = GlanceSharingDelegate::new(
                self.mtm,
                session_id,
                Some(win),
                Rc::clone(&self.active),
                Arc::clone(&self.sink),
            );
            picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            *self.active.borrow_mut() = Some(ActiveNativeSession {
                session_id,
                _delegate: delegate,
                service: None,
                picker: Some(picker.clone()),
                scoped_guards,
            });
            picker.showRelativeToRect_ofView_preferredEdge(rect, &view, edge);
        }
    }

    impl Drop for LazyShareController {
        fn drop(&mut self) {
            self.clear_active_session(true);
        }
    }

    /// Main-thread constructor encapsulating `MainThreadMarker` behind the `glance-macos` seam.
    pub fn create_lazy_share_controller(sink: EventSink) -> Option<LazyShareController> {
        MainThreadMarker::new().map(|mtm| LazyShareController::new(mtm, sink))
    }

    /// Lazily resolves `NSSharingServiceNameSendViaAirDrop` and returns its localized title
    /// without invoking any interactive UI sheet (used by live macOS verification).
    pub fn probe_airdrop_service_title() -> Option<String> {
        let _mtm = MainThreadMarker::new()?;
        // SAFETY: `NSSharingServiceNameSendViaAirDrop` is a static AppKit symbol.
        let svc =
            unsafe { NSSharingService::sharingServiceNamed(NSSharingServiceNameSendViaAirDrop) }?;
        Some(svc.title().to_string())
    }

    /// Non-interactive diagnostic report from [`verify_airdrop_delegate_and_raii_cleanup`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AirDropDelegateDiagnostics {
        pub can_perform_airdrop: bool,
        pub service_delegate_attached: bool,
        pub picker_delegate_attached: bool,
        pub remaining_scoped_guards: usize,
        pub picker_cancel_callback_emitted: bool,
        pub service_complete_callback_emitted: bool,
    }

    /// Live macOS verification helper: exercises real `NSSharingService` lookup,
    /// `GlanceSharingDelegate` Objective-C class registration & protocol attachment on both
    /// `NSSharingService` and `NSSharingServicePicker`, Objective-C delegate selector dispatch,
    /// security-scoped bookmark resolution, and full RAII teardown — strictly WITHOUT invoking
    /// `performWithItems:` or showing UI.
    pub fn verify_airdrop_delegate_and_raii_cleanup(
        file_path: &Path,
        bookmark_b64: Option<&str>,
    ) -> Result<AirDropDelegateDiagnostics, String> {
        let mtm =
            MainThreadMarker::new().ok_or_else(|| String::from("must run on macOS main thread"))?;
        let _app = NSApplication::sharedApplication(mtm);

        let spec = ShareFileSpec {
            path: file_path.to_path_buf(),
            bookmark_b64: bookmark_b64.map(String::from),
        };
        let (urls, scoped_guards) = resolve_share_urls(std::slice::from_ref(&spec));
        if urls.is_empty() {
            return Err(String::from("failed to resolve live file URL"));
        }
        let ns_items = urls_to_any_array(&urls);

        // SAFETY: `NSSharingServiceNameSendViaAirDrop` is a static AppKit symbol.
        let service =
            unsafe { NSSharingService::sharingServiceNamed(NSSharingServiceNameSendViaAirDrop) }
                .ok_or_else(|| String::from("NSSharingServiceNameSendViaAirDrop returned None"))?;
        // SAFETY: `ns_items` contains valid file `NSURL` objects.
        let can_perform_airdrop = unsafe { service.canPerformWithItems(Some(&ns_items)) };
        // SAFETY: `ns_items` contains valid file `NSURL` objects.
        let picker = unsafe {
            NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &ns_items)
        };

        let events = Arc::new(std::sync::Mutex::new(Vec::<PlatformEvent>::new()));
        let active: Rc<RefCell<Option<ActiveNativeSession>>> = Rc::new(RefCell::new(None));
        let sink_events = Arc::clone(&events);
        let sink: EventSink = Arc::new(move |ev| {
            if let Ok(mut guard) = sink_events.lock() {
                guard.push(ev);
            }
        });
        let delegate =
            GlanceSharingDelegate::new(mtm, 1, None, Rc::clone(&active), Arc::clone(&sink));

        service.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let service_delegate_attached = service.delegate(mtm).is_some();
        let picker_delegate_attached = picker.delegate().is_some();

        *active.borrow_mut() = Some(ActiveNativeSession {
            session_id: 1,
            _delegate: delegate.clone(),
            service: Some(service.clone()),
            picker: Some(picker.clone()),
            scoped_guards,
        });

        // Dispatch picker-cancel selector via real Objective-C message send -> must clear session
        // + security-scoped guards and emit `ShareCancelled { session_id: 1 }`.
        // SAFETY: Selector matches `NSSharingServicePickerDelegate` implemented on `GlanceSharingDelegate`.
        unsafe {
            let nil_service: Option<&NSSharingService> = None;
            let _: () = msg_send![&*delegate, sharingServicePicker: &*picker, didChooseSharingService: nil_service];
        }
        let picker_cancel_callback_emitted = active.borrow().is_none()
            && events
                .lock()
                .ok()
                .is_some_and(|log| log.contains(&PlatformEvent::ShareCancelled { session_id: 1 }));

        // Second session: dispatch `sharingService:didShareItems:` via real Objective-C message send
        // -> must clear session + security-scoped guards and emit `ShareCompleted { session_id: 2 }`.
        let (_, scoped_guards_2) = resolve_share_urls(&[spec]);
        let delegate2 = GlanceSharingDelegate::new(mtm, 2, None, Rc::clone(&active), sink);
        service.setDelegate(Some(ProtocolObject::from_ref(&*delegate2)));
        *active.borrow_mut() = Some(ActiveNativeSession {
            session_id: 2,
            _delegate: delegate2.clone(),
            service: Some(service.clone()),
            picker: None,
            scoped_guards: scoped_guards_2,
        });
        // SAFETY: Selector matches `NSSharingServiceDelegate` implemented on `GlanceSharingDelegate`.
        unsafe {
            let _: () =
                msg_send![&*delegate2, sharingService: &*service, didShareItems: &*ns_items];
        }
        let service_complete_callback_emitted = active.borrow().is_none()
            && events
                .lock()
                .ok()
                .is_some_and(|log| log.contains(&PlatformEvent::ShareCompleted { session_id: 2 }));

        let remaining_scoped_guards = active
            .borrow()
            .as_ref()
            .map_or(0, |s| s.scoped_guards.len());

        Ok(AirDropDelegateDiagnostics {
            can_perform_airdrop,
            service_delegate_attached,
            picker_delegate_attached,
            remaining_scoped_guards,
            picker_cancel_callback_emitted,
            service_complete_callback_emitted,
        })
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    AirDropDelegateDiagnostics, LazyShareController, create_lazy_share_controller,
    probe_airdrop_service_title, verify_airdrop_delegate_and_raii_cleanup,
};
