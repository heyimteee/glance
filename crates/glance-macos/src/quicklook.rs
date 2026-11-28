//! Native Space Quick Look for the Shelf (`QLPreviewPanel` / QuickLookUI).
//!
//! Unlike the thumbnail path, this uses the real Quick Look preview panel. It exists only while
//! a preview is open: the controller, its temporary text file, and any security-scoped access
//! guard are dropped on close, and no timer or polling loop is installed.
//!
//! Focus contract:
//! - The Shelf panel is already the key window in its explicit keyboard mode. The native panel
//!   is given `NonactivatingPanel` style and made key directly (`orderFrontRegardless` +
//!   `makeKeyWindow`), so Quick Look receives Space/Escape while the previous app stays
//!   frontmost and Glance never re-activates.
//! - Closing the panel restores the Shelf as the key window (AppKit's previous-key-window
//!   handoff). The controller only asks the core to resume the Shelf keys while Glance still
//!   owns the keyboard session; a close caused by the user switching apps does not steal them.
//! - The pasteboard and cursor are never touched.

/// Snapshot of the live preview controller, used by the opt-in live harness.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewState {
    pub open: bool,
    pub focused: bool,
    pub item_url: Option<String>,
    pub current_item_url: Option<String>,
    pub temp_path: Option<std::path::PathBuf>,
    pub security_scoped: bool,
}

impl PreviewState {
    pub const fn closed() -> Self {
        Self {
            open: false,
            focused: false,
            item_url: None,
            current_item_url: None,
            temp_path: None,
            security_scoped: false,
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::panic::AssertUnwindSafe;
    use std::path::PathBuf;
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use block2::RcBlock;
    use glance_core::shelf::{ShelfEntry, shelf_text_fits};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
    use objc2_app_kit::{
        NSApplicationDidResignActiveNotification, NSEvent, NSEventType,
        NSWindowDidResignKeyNotification, NSWindowStyleMask, NSWorkspace,
    };
    use objc2_foundation::{
        NSBundle, NSNotification, NSNotificationCenter, NSOperationQueue, NSString, NSURL,
    };

    use super::PreviewState;
    use crate::shelf::{SecurityScopedAccess, resolve_security_scoped_bookmark};

    /// Above `OverlayLevel::AboveOverlays` (27), so the native panel is not hidden behind the
    /// expanded notch.
    const QUICKLOOK_PANEL_LEVEL: isize = 28;

    static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

    thread_local! {
        static PREVIEW: RefCell<Option<Retained<GlanceShelfQuickLookController>>> =
            const { RefCell::new(None) };
        /// Set when Glance resigns active while the panel is open (the user switched apps).
        /// A native Space/Escape close keeps the app active, so the Shelf may take its keys
        /// back; a user switch must never steal them.
        static USER_SWITCHED: Cell<bool> = const { Cell::new(false) };
    }

    /// AppKit state borrowed from the shared panel while the preview is open and restored on
    /// close, so later Quick Look users in this process see the stock panel again.
    #[derive(Clone, Copy)]
    struct PanelSettings {
        style_mask: NSWindowStyleMask,
        becomes_key_only_if_needed: bool,
        hides_on_deactivate: bool,
        level: isize,
    }

    struct PreviewItem {
        url: Retained<NSURL>,
        item_url: String,
        temp_path: Option<PathBuf>,
        access: Option<SecurityScopedAccess>,
        on_close: Option<Box<dyn FnOnce(bool)>>,
        panel: PanelSettings,
        previous_frontmost: Option<i32>,
    }

    impl PreviewItem {
        fn from_entry(entry: &ShelfEntry, panel: PanelSettings) -> Option<Self> {
            let (url, temp_path, access) = match entry {
                ShelfEntry::File(file) => {
                    let resolved = file
                        .bookmark_bytes()
                        .and_then(|bytes| resolve_security_scoped_bookmark(&bytes).ok());
                    match resolved {
                        Some(resolved) => {
                            (resolved.access.url().retain(), None, Some(resolved.access))
                        }
                        None => {
                            let path_str = file.path.to_string_lossy();
                            (
                                NSURL::fileURLWithPath(&NSString::from_str(&path_str)),
                                None,
                                None,
                            )
                        }
                    }
                }
                ShelfEntry::Text(text) => {
                    let path = write_bounded_temp_text(&text.text)?;
                    let path_str = path.to_string_lossy();
                    let url = NSURL::fileURLWithPath(&NSString::from_str(&path_str));
                    (url, Some(path), None)
                }
            };
            let item_url = url.absoluteString()?.to_string();
            Some(Self {
                url,
                item_url,
                temp_path,
                access,
                on_close: None,
                panel,
                previous_frontmost: None,
            })
        }

        /// `resume_keys` is true only while Glance still owns the keyboard session; closing
        /// because the user switched apps must not steal the keys back.
        fn finish(mut self, resume_keys: bool) {
            self.remove_temp_file();
            // The security-scoped guard is dropped while the app is still on the main thread.
            let _ = self.access.take();
            if let Some(on_close) = self.on_close.take() {
                on_close(resume_keys);
            }
        }

        fn remove_temp_file(&mut self) {
            if let Some(path) = self.temp_path.take() {
                drop(fs::remove_file(path));
            }
        }
    }

    impl Drop for PreviewItem {
        fn drop(&mut self) {
            self.remove_temp_file();
        }
    }

    /// Writes one bounded, private `.txt` file for the native text preview.
    fn write_bounded_temp_text(text: &str) -> Option<PathBuf> {
        if !shelf_text_fits(text) {
            return None;
        }
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "glance-shelf-preview-{}-{seq}-{nanos}.txt",
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .ok()?;
        if file.write_all(text.as_bytes()).is_err() {
            drop(fs::remove_file(&path));
            return None;
        }
        Some(path)
    }

    struct PreviewIvars {
        item: RefCell<Option<PreviewItem>>,
        observers: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
    }

    define_class!(
        #[unsafe(super(objc2_foundation::NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceShelfQuickLookController"]
        #[ivars = PreviewIvars]
        struct GlanceShelfQuickLookController;

        unsafe impl NSObjectProtocol for GlanceShelfQuickLookController {}

        impl GlanceShelfQuickLookController {
            #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
            fn number_of_preview_items(&self, _panel: &AnyObject) -> isize {
                if self.ivars().item.borrow().is_some() {
                    1
                } else {
                    0
                }
            }

            #[unsafe(method(previewPanel:previewItemAtIndex:))]
            fn preview_item_at(&self, _panel: &AnyObject, index: isize) -> *mut AnyObject {
                if index != 0 {
                    return std::ptr::null_mut();
                }
                let item = self.ivars().item.borrow();
                match item.as_ref() {
                    // The data source returns an autoreleased `id`; the controller owns the URL
                    // for the whole panel lifetime.
                    Some(item) => Retained::as_ptr(&item.url) as *const AnyObject as *mut AnyObject,
                    None => std::ptr::null_mut(),
                }
            }

            /// Quick Look invokes this delegate hook for events it does not consume. Space and
            /// Escape are the native close gestures; order the panel out and let the panel's
            /// resign-key notification perform the actual resource cleanup outside this method.
            #[unsafe(method(previewPanel:handleEvent:))]
            fn handle_event(&self, panel: &AnyObject, event: &NSEvent) -> Bool {
                // Keep the controller alive even if the resign-key notification is delivered
                // synchronously by `orderOut` below.
                let _keep_alive = Message::retain(self);
                if event.r#type() == NSEventType::KeyDown
                    && matches!(event.keyCode(), 49 | 53)
                {
                    // Quick Look normally consumes the key-down and orders itself out; this
                    // hook is the fallback for versions that forward it to the delegate.
                    // SAFETY: `panel` is the live QLPreviewPanel passed by Quick Look.
                    unsafe {
                        let _: () = msg_send![panel, orderOut: Option::<&AnyObject>::None];
                    }
                    Bool::YES
                } else {
                    Bool::NO
                }
            }

            #[unsafe(method(windowWillClose:))]
            fn window_will_close(&self, _notification: &NSNotification) {
                let _keep_alive = Message::retain(self);
                let panel = shared_panel();
                if let Some(panel) = panel {
                    // SAFETY: the shared panel is live on the main thread.
                    unsafe {
                        let _: () = msg_send![&*panel, orderOut: Option::<&AnyObject>::None];
                    }
                }
            }
        }
    );

    impl GlanceShelfQuickLookController {
        fn new(mtm: MainThreadMarker, item: PreviewItem) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(PreviewIvars {
                item: RefCell::new(Some(item)),
                observers: RefCell::new(Vec::new()),
            });
            // SAFETY: `NSObject`'s init on an allocated `MainThreadOnly` subclass with its ivars
            // already set.
            unsafe { msg_send![super(this), init] }
        }

        fn take_item(&self) -> Option<PreviewItem> {
            self.ivars().item.borrow_mut().take()
        }

        fn store_observer(&self, token: Retained<ProtocolObject<dyn NSObjectProtocol>>) {
            self.ivars().observers.borrow_mut().push(token);
        }

        fn remove_observers(&self) {
            for token in self.ivars().observers.borrow_mut().drain(..) {
                let token: &AnyObject = token.as_ref();
                // SAFETY: each token came from `addObserverForName:...` and is removed exactly
                // once, on the main thread.
                unsafe {
                    NSNotificationCenter::defaultCenter().removeObserver(token);
                }
            }
        }
    }

    fn frontmost_pid() -> Option<i32> {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| app.processIdentifier())
    }

    /// Loads `QuickLookUI.framework` on the first preview instead of adding it to every launch.
    /// Quick Look is never touched by the idle app or the default test suite.
    fn ensure_framework() -> bool {
        if AnyClass::get(c"QLPreviewPanel").is_some() {
            return true;
        }
        let path = NSString::from_str("/System/Library/Frameworks/QuickLookUI.framework");
        let Some(bundle) = NSBundle::bundleWithPath(&path) else {
            return false;
        };
        // SAFETY: this is Apple's system QuickLookUI framework; loading it only registers the
        // preview classes used below. The framework is not unloaded (Objective-C images cannot
        // be safely unloaded).
        unsafe { bundle.load() }
    }

    fn shared_panel() -> Option<Retained<AnyObject>> {
        if !ensure_framework() {
            return None;
        }
        // SAFETY: `ensure_framework` registered QuickLookUI's classes;
        // `sharedPreviewPanel` returns the process-wide singleton.
        unsafe {
            let class = AnyClass::get(c"QLPreviewPanel")?;
            let panel: Option<Retained<AnyObject>> = msg_send![class, sharedPreviewPanel];
            panel
        }
    }

    fn panel_is_visible(panel: &AnyObject) -> bool {
        // SAFETY: `panel` is a live QLPreviewPanel.
        unsafe { msg_send![panel, isVisible] }
    }

    fn panel_is_key(panel: &AnyObject) -> bool {
        // SAFETY: `panel` is a live QLPreviewPanel.
        unsafe { msg_send![panel, isKeyWindow] }
    }

    fn panel_settings(panel: &AnyObject) -> PanelSettings {
        // SAFETY: `panel` is a live QLPreviewPanel; every getter has its AppKit default value
        // type.
        unsafe {
            PanelSettings {
                style_mask: msg_send![panel, styleMask],
                becomes_key_only_if_needed: msg_send![panel, becomesKeyOnlyIfNeeded],
                hides_on_deactivate: msg_send![panel, hidesOnDeactivate],
                level: msg_send![panel, level],
            }
        }
    }

    fn apply_panel_settings(panel: &AnyObject, settings: &PanelSettings) {
        // SAFETY: `panel` is a live QLPreviewPanel and every setter receives its AppKit type.
        unsafe {
            let _: () = msg_send![panel, setStyleMask: settings.style_mask];
            let _: () = msg_send![
                panel,
                setBecomesKeyOnlyIfNeeded: settings.becomes_key_only_if_needed
            ];
            let _: () = msg_send![panel, setHidesOnDeactivate: settings.hides_on_deactivate];
            let _: () = msg_send![panel, setLevel: settings.level];
        }
    }

    fn show_panel_settings(panel: &AnyObject, original_style: NSWindowStyleMask) {
        // SAFETY: `panel` is a live QLPreviewPanel. A nonactivating style lets it become key
        // while the previous app stays frontmost (the Shelf panel's own key session is already
        // admitted by `KeyPolicy::Explicit`); `becomesKeyOnlyIfNeeded` would skip becoming key.
        unsafe {
            let _: () = msg_send![
                panel,
                setStyleMask: original_style | NSWindowStyleMask::NonactivatingPanel
            ];
            let _: () = msg_send![panel, setBecomesKeyOnlyIfNeeded: false];
            let _: () = msg_send![panel, setHidesOnDeactivate: false];
            let _: () = msg_send![panel, setLevel: QUICKLOOK_PANEL_LEVEL];
        }
    }

    fn panel_current_item_url(panel: &AnyObject) -> Option<String> {
        // SAFETY: `panel` is a live QLPreviewPanel; `currentPreviewItem` returns an `NSURL`
        // (which conforms to `QLPreviewItem`), and `absoluteString` is a Foundation getter.
        unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![panel, currentPreviewItem];
            let url: Option<Retained<AnyObject>> = msg_send![&*item?, previewItemURL];
            let absolute: Retained<NSString> = msg_send![&*url?, absoluteString];
            Some(absolute.to_string())
        }
    }

    fn clear_panel_owner(panel: &AnyObject) {
        // SAFETY: both properties are `assign` on QLPreviewPanel; clearing them before the
        // controller drops prevents a dangling data source/delegate.
        unsafe {
            let _: () = msg_send![panel, setDataSource: Option::<&AnyObject>::None];
            let _: () = msg_send![panel, setDelegate: Option::<&AnyObject>::None];
        }
    }

    /// Opens the native panel for one selected Shelf entry.
    ///
    /// Returns `false` without side effects when another preview is already open, the entry has
    /// no valid payload, the panel cannot become key, or the process is not on AppKit's main
    /// thread.
    pub fn preview_shelf_entry(entry: &ShelfEntry, on_close: Box<dyn FnOnce(bool)>) -> bool {
        let Some(_mtm) = MainThreadMarker::new() else {
            return false;
        };
        if PREVIEW.with(|slot| slot.borrow().is_some()) {
            return false;
        }
        let Some(panel) = shared_panel() else {
            return false;
        };
        let panel_obj: &AnyObject = &panel;
        let settings = panel_settings(panel_obj);
        let Some(mut item) = PreviewItem::from_entry(entry, settings) else {
            return false;
        };
        item.on_close = Some(on_close);
        // The previous app must remain frontmost throughout a nonactivating preview. Comparing
        // it on close also catches a user switch even if the resign-active notification races.
        item.previous_frontmost = frontmost_pid();
        let controller = GlanceShelfQuickLookController::new(_mtm, item);

        // Install the resign-key observer before showing: Quick Look's own close path orders the
        // panel out, and that notification is where the controller and temp file are released.
        let center = NSNotificationCenter::defaultCenter();
        let queue = NSOperationQueue::mainQueue();
        let block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            // Cleanup may drop the Objective-C controller, so keep it outside any method body.
            drop(std::panic::catch_unwind(AssertUnwindSafe(close_preview)));
        });
        // SAFETY: `NSWindowDidResignKeyNotification` is a static AppKit constant; the observer
        // filters on the live panel and is removed in `close_preview`.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidResignKeyNotification),
                Some(panel_obj),
                Some(&queue),
                &block,
            )
        };
        controller.store_observer(token);

        // Remember a real user switch while the panel is open: a native Space/Escape close
        // keeps the app active, so it can hand the Shelf its keys back.
        USER_SWITCHED.with(|flag| flag.set(false));
        let switched_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            USER_SWITCHED.with(|flag| flag.set(true));
        });
        // SAFETY: `NSApplicationDidResignActiveNotification` is a static AppKit constant; the
        // observer is removed in `close_preview`.
        let switched_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidResignActiveNotification),
                None,
                Some(&queue),
                &switched_block,
            )
        };
        controller.store_observer(switched_token);

        PREVIEW.with(|slot| *slot.borrow_mut() = Some(controller.clone()));

        let controller_obj: &AnyObject = &controller;
        // SAFETY: QLPreviewPanel's dataSource/delegate are `assign`; the thread-local controller
        // outlives them until `clear_panel_owner` runs on close.
        unsafe {
            let _: () = msg_send![panel_obj, setDataSource: controller_obj];
            let _: () = msg_send![panel_obj, setDelegate: controller_obj];
        }
        show_panel_settings(panel_obj, settings.style_mask);
        // The Shelf panel is already key in explicit mode; adding a nonactivating Quick Look
        // key window keeps the previous app frontmost instead of activating Glance.
        unsafe {
            // SAFETY: `panel_obj` is the live shared QLPreviewPanel on the main thread.
            let _: () = msg_send![panel_obj, orderFrontRegardless];
            let _: () = msg_send![panel_obj, makeKeyWindow];
            // Reload only after ordering in: the shared panel otherwise keeps the previous
            // preview item when the data source changes between openings.
            let _: () = msg_send![panel_obj, reloadData];
            let _: () = msg_send![panel_obj, refreshCurrentPreviewItem];
        }
        if !panel_is_key(panel_obj) {
            close_preview();
            return false;
        }
        true
    }

    /// Closes the active native preview, including its temp file and security-scoped access.
    pub fn close_preview() -> bool {
        let Some(_mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(controller) = PREVIEW.with(|slot| slot.borrow_mut().take()) else {
            return false;
        };
        let panel = shared_panel();
        if let Some(panel) = panel.as_deref() {
            clear_panel_owner(panel);
            if panel_is_visible(panel) {
                // SAFETY: the shared panel is live on the main thread.
                unsafe {
                    let _: () = msg_send![panel, orderOut: Option::<&AnyObject>::None];
                }
            }
        }
        controller.remove_observers();
        let switched = USER_SWITCHED.with(|flag| flag.replace(false));
        let previous_frontmost = controller
            .ivars()
            .item
            .borrow()
            .as_ref()
            .and_then(|item| item.previous_frontmost);
        let resume_keys = !switched && frontmost_pid() == previous_frontmost;
        if let Some(item) = controller.take_item() {
            if let Some(panel) = panel.as_deref() {
                apply_panel_settings(panel, &item.panel);
            }
            item.finish(resume_keys);
        }
        true
    }

    pub fn preview_state() -> PreviewState {
        PREVIEW.with(|slot| {
            let slot = slot.borrow();
            let Some(controller) = slot.as_ref() else {
                return PreviewState::closed();
            };
            let item = controller.ivars().item.borrow();
            let Some(item) = item.as_ref() else {
                return PreviewState::closed();
            };
            let panel = shared_panel();
            let focused = panel.as_deref().is_some_and(panel_is_key);
            let current_item_url = panel.as_deref().and_then(panel_current_item_url);
            PreviewState {
                open: true,
                focused,
                item_url: Some(item.item_url.clone()),
                current_item_url,
                temp_path: item.temp_path.clone(),
                security_scoped: item
                    .access
                    .as_ref()
                    .is_some_and(SecurityScopedAccess::is_active),
            }
        })
    }
}

#[cfg(target_os = "macos")]
pub use imp::{close_preview, preview_shelf_entry, preview_state};

#[cfg(not(target_os = "macos"))]
pub fn preview_shelf_entry(
    _entry: &glance_core::shelf::ShelfEntry,
    _on_close: Box<dyn FnOnce(bool)>,
) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub const fn close_preview() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub const fn preview_state() -> PreviewState {
    PreviewState::closed()
}
