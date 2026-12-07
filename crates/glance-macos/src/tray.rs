//! Native macOS `NSStatusItem` + `NSMenu` controller with a compile-time baked
//! 2× Retina template icon (`36×36` px -> `18×18` pt) and dynamic show/hide support.

/// Logical point size of Glance's monochrome menu bar template icon (`18×18` pt).
pub const TRAY_ICON_POINTS: f64 = 18.0;

/// Pixel size of Glance's 2× Retina menu bar template icon (`36×36` px).
pub const TRAY_ICON_PIXELS: usize = 36;

/// Initial visibility and menu toggle state for [`StatusItemController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayConfig {
    pub visible: bool,
    pub exclude_from_capture: bool,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            visible: true,
            exclude_from_capture: false,
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::dev_build;
    use std::ptr;
    use std::sync::Arc;

    use glance_core::platform::TrayAction;
    use objc2::rc::Retained;
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
    };
    use objc2_app_kit::{
        NSApplication, NSBitmapFormat, NSBitmapImageRep, NSControlStateValueOff,
        NSControlStateValueOn, NSDeviceRGBColorSpace, NSEventModifierFlags,
        NSEventTrackingRunLoopMode, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
        NSVariableStatusItemLength,
    };
    use objc2_foundation::{
        NSObject, NSObjectProtocol, NSPoint, NSRunLoop, NSSize, NSString, NSTimer,
    };

    use super::{TRAY_ICON_PIXELS, TRAY_ICON_POINTS, TrayConfig};
    use crate::tray_icon_mask::MENUBAR_ICON_ALPHA_36X36;

    type ActionSink = Arc<dyn Fn(TrayAction) + Send + Sync>;

    struct MenuTargetIvars {
        action: TrayAction,
        sink: ActionSink,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceStatusMenuTarget"]
        #[ivars = MenuTargetIvars]
        struct MenuTarget;

        impl MenuTarget {
            #[unsafe(method(onMenuAction:))]
            fn on_action(&self, _sender: &NSMenuItem) {
                let ivars = self.ivars();
                let action = ivars.action;
                let sink = Arc::clone(&ivars.sink);
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    sink(action);
                }))
                .is_err()
                {
                    // Never allow a Rust panic to unwind across the Objective-C FFI boundary.
                }
            }

            #[unsafe(method(validateMenuItem:))]
            fn validate(&self, _sender: &NSMenuItem) -> bool {
                true
            }
        }
    );

    impl MenuTarget {
        fn new(mtm: MainThreadMarker, action: TrayAction, sink: ActionSink) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(MenuTargetIvars { action, sink });
            // SAFETY: `NSObject`'s designated initializer `init` is valid on a freshly allocated
            // `GlanceStatusMenuTarget` whose ivars were initialized via `set_ivars`.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Constructs Glance's 2× Retina template `NSImage` (`18×18` pt backed by a `36×36` px
    /// `NSBitmapImageRep`) directly from the baked alpha mask with zero intermediate heap
    /// allocation and zero SVG/ImageIO parser dependencies.
    pub fn menubar_template_image() -> Option<Retained<NSImage>> {
        let side = TRAY_ICON_PIXELS as isize;
        let bytes_per_row = (TRAY_ICON_PIXELS * 4) as isize;

        // SAFETY: Passing `planes = null_mut()` asks AppKit to allocate and own the RGBA8
        // backing store for a 36×36 32-bpp non-premultiplied RGB+Alpha bitmap using the static
        // `NSDeviceRGBColorSpace` constant.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                ptr::null_mut(),
                side,
                side,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                NSBitmapFormat::AlphaNonpremultiplied,
                bytes_per_row,
                32,
            )
        }?;

        let data_ptr = rep.bitmapData();
        if data_ptr.is_null() {
            return None;
        }

        // SAFETY: `rep` owns a freshly allocated `36 * 36 * 4`-byte RGBA buffer; writing pure
        // black RGB `(0, 0, 0)` with our template alpha mask stays strictly in bounds and is
        // valid for both premultiplied and non-premultiplied template rendering.
        let dst = unsafe {
            std::slice::from_raw_parts_mut(data_ptr, TRAY_ICON_PIXELS * TRAY_ICON_PIXELS * 4)
        };
        for (px, &alpha) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(MENUBAR_ICON_ALPHA_36X36.iter())
        {
            *px = [0, 0, 0, alpha];
        }

        let image = NSImage::initWithSize(
            NSImage::alloc(),
            NSSize::new(TRAY_ICON_POINTS, TRAY_ICON_POINTS),
        );
        image.addRepresentation(&rep);
        image.setTemplate(true);
        image.setAccessibilityDescription(Some(&NSString::from_str("Glance")));
        Some(image)
    }

    struct QaMenuTargetIvars {
        menu: Retained<NSMenu>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceQaMenuTarget"]
        #[ivars = QaMenuTargetIvars]
        struct QaMenuTarget;

        unsafe impl NSObjectProtocol for QaMenuTarget {}

        impl QaMenuTarget {
            #[unsafe(method(qaFire:))]
            fn qa_fire(&self, _timer: &NSTimer) {
                crate::objc_guard::guarded_void("qa_fire_menu", || {
                    glance_core::diag::event(glance_core::diag::Level::Debug, "settings.menu")
                        .field("action", "fire_begin")
                        .emit();
                    // Mimic AppKit's real selection order: dismiss the menu first, deliver the
                    // action after tracking ends. Sending the action before cancelTracking
                    // stamped the request ~240 ms before the menu closed, inflating target 1.
                    self.ivars().menu.cancelTracking();
                    glance_core::diag::event(glance_core::diag::Level::Debug, "settings.menu")
                        .field("action", "cancel_returned")
                        .emit();
                });
            }
        }
    );

    impl QaMenuTarget {
        fn new(mtm: MainThreadMarker, menu: &Retained<NSMenu>) -> Retained<Self> {
            let this = mtm
                .alloc()
                .set_ivars(QaMenuTargetIvars { menu: menu.clone() });
            // SAFETY: NSObject's designated initializer on a freshly allocated subclass.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Main-thread RAII controller owning Glance's native `NSStatusItem`, `NSMenu`, and
    /// retained Objective-C action targets.
    ///
    /// Supports dynamic show/hide (`set_visible`) without restarting the application: hiding
    /// removes and releases the `NSStatusItem` from `NSStatusBar::systemStatusBar()`, while
    /// showing lazily re-attaches it with the current menu and checkmark state.
    pub struct StatusItemController {
        mtm: MainThreadMarker,
        menu: Retained<NSMenu>,
        exclude_item: Retained<NSMenuItem>,
        action_items: Vec<Retained<NSMenuItem>>,
        targets: Vec<Retained<MenuTarget>>,
        status_item: Option<Retained<NSStatusItem>>,
        exclude_from_capture: bool,
    }

    impl StatusItemController {
        /// QA-only: open the status menu and choose "Settings…" while menu tracking is active.
        pub fn qa_open_settings_menu(&self) -> bool {
            if !crate::settings_window::qa_harness_enabled() {
                return false;
            }
            let Some(status_item) = self.status_item.as_ref() else {
                return false;
            };
            let Some(button) = status_item.button(self.mtm) else {
                return false;
            };
            let target = QaMenuTarget::new(self.mtm, &self.menu);
            // SAFETY: The target is the live QA timer target and the selector is its method.
            let timer = unsafe {
                NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                    0.35,
                    &target,
                    sel!(qaFire:),
                    None,
                    false,
                )
            };
            // SAFETY: `timer` is live and event tracking is the mode an open status menu uses.
            unsafe {
                NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSEventTrackingRunLoopMode);
            }
            let _ = self.menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                NSPoint::ZERO,
                Some(&button),
            );
            glance_core::diag::event(glance_core::diag::Level::Debug, "settings.menu")
                .field("action", "popup_returned")
                .emit();
            // Real AppKit sends the item action after the menu tracking loop ends.
            let title = NSString::from_str("Settings…");
            let index = self.menu.indexOfItemWithTitle(&title);
            if index >= 0
                && let Some(item) = self.menu.itemAtIndex(index)
                && let Some(target) = item.target()
            {
                glance_core::diag::event(glance_core::diag::Level::Debug, "settings.menu")
                    .field("action", "deferred")
                    .emit();
                // SAFETY: the item target is the live status-menu target.
                let _: () = unsafe { msg_send![&*target, onMenuAction: &*item] };
            }
            true
        }

        /// Creates the status menu controller and optionally attaches the `NSStatusItem`
        /// immediately when `config.visible` is `true`.
        pub fn new(
            mtm: MainThreadMarker,
            config: TrayConfig,
            on_action: impl Fn(TrayAction) + Send + Sync + 'static,
        ) -> Self {
            let sink: ActionSink = Arc::new(on_action);
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(true);
            if dev_build() {
                let title = NSString::from_str("Glance Dev — test build");
                let empty = NSString::from_str("");
                // SAFETY: the item is a new NSMenuItem allocated on the main thread; no action.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &title,
                        None,
                        &empty,
                    )
                };
                item.setEnabled(false);
                menu.insertItem_atIndex(&item, 0);
                if let Some(separator) = NSMenuItem::separatorItem(mtm).into() {
                    let separator: Retained<NSMenuItem> = separator;
                    menu.insertItem_atIndex(&separator, 1);
                }
            }

            let mut action_items = Vec::with_capacity(5);
            let mut targets = Vec::with_capacity(5);

            let mut add_action = |title: &str,
                                  key_eq: &str,
                                  mods: Option<NSEventModifierFlags>,
                                  action: TrayAction|
             -> Retained<NSMenuItem> {
                let title_ns = NSString::from_str(title);
                let key_ns = NSString::from_str(key_eq);
                // SAFETY: `onMenuAction:` matches the exact Objective-C selector declared on
                // `GlanceStatusMenuTarget` via `define_class!`.
                // SAFETY: the item is a new NSMenuItem allocated on the main thread; no action.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &title_ns,
                        Some(sel!(onMenuAction:)),
                        &key_ns,
                    )
                };
                if let Some(flags) = mods {
                    item.setKeyEquivalentModifierMask(flags);
                }
                let target = MenuTarget::new(mtm, action, Arc::clone(&sink));
                // SAFETY: `NSMenuItem::setTarget` stores a weak/unretained pointer; we retain
                // `target` in `self.targets` for the lifetime of the item and clear every item's
                // target to `None` in `Drop` before dropping `self.targets`.
                unsafe {
                    item.setTarget(Some(&target));
                }
                menu.addItem(&item);
                targets.push(target);
                action_items.push(item.clone());
                item
            };

            let _toggle_item = add_action("Toggle Glance", "", None, TrayAction::ToggleGlance);
            menu.addItem(&NSMenuItem::separatorItem(mtm));

            let exclude_item = add_action(
                "Exclude from Capture",
                "",
                None,
                TrayAction::ToggleExcludeFromCapture,
            );
            exclude_item.setState(if config.exclude_from_capture {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            menu.addItem(&NSMenuItem::separatorItem(mtm));

            let _settings_item = add_action(
                "Settings…",
                ",",
                Some(NSEventModifierFlags::Command),
                TrayAction::OpenSettings,
            );
            let _memory_item =
                add_action("Memory Monitor", "", None, TrayAction::OpenMemoryMonitor);
            menu.addItem(&NSMenuItem::separatorItem(mtm));

            let _quit_item = add_action(
                "Quit Glance",
                "q",
                Some(NSEventModifierFlags::Command),
                TrayAction::Quit,
            );

            let mut controller = Self {
                mtm,
                menu,
                exclude_item,
                action_items,
                targets,
                status_item: None,
                exclude_from_capture: config.exclude_from_capture,
            };

            if config.visible {
                controller.attach_status_item();
            }

            controller
        }

        pub const fn is_visible(&self) -> bool {
            self.status_item.is_some()
        }

        pub const fn exclude_from_capture(&self) -> bool {
            self.exclude_from_capture
        }

        pub fn menu(&self) -> &NSMenu {
            &self.menu
        }

        /// Screen rect of the status-item button, for the real-input driver.
        pub fn qa_button_rect(&self) -> Option<objc2_foundation::NSRect> {
            let status_item = self.status_item.as_ref()?;
            let button = status_item.button(self.mtm)?;
            let bounds = button.bounds();
            let in_window = button.convertRect_toView(bounds, None);
            let window = button.window()?;
            Some(window.convertRectToScreen(in_window))
        }

        pub fn status_item(&self) -> Option<&NSStatusItem> {
            self.status_item.as_deref()
        }

        /// Dynamically shows or hides the native `NSStatusItem` without restarting the app.
        pub fn set_visible(&mut self, visible: bool) {
            match (visible, self.status_item.is_some()) {
                (true, false) => self.attach_status_item(),
                (false, true) => self.detach_status_item(),
                _ => {}
            }
        }

        /// Updates the "Exclude from Capture" menu checkmark immediately.
        pub fn set_exclude_from_capture(&mut self, excluded: bool) {
            self.exclude_from_capture = excluded;
            self.exclude_item.setState(if excluded {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        fn attach_status_item(&mut self) {
            // Ensure AppKit's shared application singleton is initialized before requesting a
            // status bar slot (idempotent inside Rune, required for standalone live tests).
            let _app = NSApplication::sharedApplication(self.mtm);
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(NSVariableStatusItemLength);
            if let Some(button) = item.button(self.mtm) {
                if let Some(icon) = menubar_template_image() {
                    button.setImage(Some(&icon));
                }
                let tip = if dev_build() {
                    "Glance Dev (test build)"
                } else {
                    "Glance"
                };
                button.setToolTip(Some(&NSString::from_str(tip)));
            }
            item.setMenu(Some(&self.menu));
            self.status_item = Some(item);
        }

        fn detach_status_item(&mut self) {
            if let Some(item) = self.status_item.take() {
                item.setMenu(None);
                let bar = NSStatusBar::systemStatusBar();
                bar.removeStatusItem(&item);
            }
        }
    }

    impl Drop for StatusItemController {
        fn drop(&mut self) {
            self.detach_status_item();
            // Detach every weak/unretained Objective-C target BEFORE `self.targets` drops.
            for item in &self.action_items {
                // SAFETY: Clearing `target` to `None` on main-thread `NSMenuItem`s breaks the
                // unretained reference before the corresponding `MenuTarget` objects are released.
                unsafe {
                    item.setTarget(None);
                }
            }
            self.menu.removeAllItems();
            self.action_items.clear();
            self.targets.clear();
        }
    }

    /// Convenience main-thread wrapper for callers outside `glance-macos` so `objc2` types
    /// stay encapsulated behind the crate boundary.
    pub fn install_status_item(
        config: TrayConfig,
        on_action: impl Fn(TrayAction) + Send + Sync + 'static,
    ) -> Option<StatusItemController> {
        MainThreadMarker::new().map(|mtm| StatusItemController::new(mtm, config, on_action))
    }
}

#[cfg(target_os = "macos")]
pub use imp::{StatusItemController, install_status_item, menubar_template_image};

/// A `.dev` bundle or an explicit diagnostic launch gets a visible DEV marker in the menu.
fn dev_build() -> bool {
    if std::env::var_os("GLANCE_DEV_DIAG").is_some() {
        return true;
    }
    objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .is_some_and(|id| id.ends_with(".dev"))
}
