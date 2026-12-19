//! macOS display enumeration, hardware notch detection, persistent ColorSync UUID
//! resolution, and screen-parameter change observation.

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use glance_core::display::{DisplayGeometry, NotchGeometry, appkit_rect_to_top_down};
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSApplicationDidChangeScreenParametersNotification, NSScreen};
    use objc2_core_foundation::{CFRetained, CFUUID};
    use objc2_core_graphics::{CGDirectDisplayID, CGMainDisplayID};
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol, NSOperationQueue,
        NSString,
    };

    #[link(name = "ColorSync", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateUUIDFromDisplayID(
            display_id: CGDirectDisplayID,
        ) -> Option<NonNull<CFUUID>>;
    }

    /// Returns the active primary `CGDirectDisplayID`.
    pub fn main_display_id() -> u32 {
        CGMainDisplayID()
    }

    /// Resolves a persistent ColorSync display UUID string for `display_id`.
    ///
    /// Returns `None` without panicking if the display ID is invalid or tearing down.
    pub fn display_uuid(display_id: u32) -> Option<String> {
        if display_id == 0 {
            return None;
        }
        // SAFETY: `CGDisplayCreateUUIDFromDisplayID` follows the CoreFoundation Create rule:
        // when non-null it returns a +1 retained `CFUUIDRef` owned by the caller, which
        // `CFRetained::from_raw` releases on drop.
        let uuid = unsafe {
            CGDisplayCreateUUIDFromDisplayID(display_id).map(|p| CFRetained::from_raw(p))
        }?;
        let cf_str = CFUUID::new_string(None, Some(&uuid))?;
        Some(cf_str.to_string())
    }

    /// Enumerates all connected displays with hardware notch insets and top-down geometry.
    pub fn connected_displays(mtm: MainThreadMarker) -> Vec<DisplayGeometry> {
        let screens = NSScreen::screens(mtm);
        let primary_height = screens
            .firstObject()
            .map(|s| s.frame().size.height as f32)
            .unwrap_or(0.0);

        let screen_number_key = NSString::from_str("NSScreenNumber");
        let mut out = Vec::with_capacity(screens.count());

        for index in 0..screens.count() {
            let screen = screens.objectAtIndex(index);
            let raw_frame = screen.frame();
            let raw_visible = screen.visibleFrame();
            let frame = appkit_rect_to_top_down(
                primary_height,
                raw_frame.origin.x as f32,
                raw_frame.origin.y as f32,
                raw_frame.size.width as f32,
                raw_frame.size.height as f32,
            );
            let visible_frame = appkit_rect_to_top_down(
                primary_height,
                raw_visible.origin.x as f32,
                raw_visible.origin.y as f32,
                raw_visible.size.width as f32,
                raw_visible.size.height as f32,
            );

            let safe_area_top = screen.safeAreaInsets().top.max(0.0) as f32;
            let aux_top_left_width = screen.auxiliaryTopLeftArea().size.width.max(0.0) as f32;
            let aux_top_right_width = screen.auxiliaryTopRightArea().size.width.max(0.0) as f32;
            let scale = screen.backingScaleFactor();
            let localized = screen.localizedName().to_string();
            let name = (!localized.is_empty()).then_some(localized);

            let display_id = screen
                .deviceDescription()
                .objectForKey(&screen_number_key)
                .and_then(|obj| {
                    obj.downcast_ref::<NSNumber>()
                        .map(NSNumber::unsignedIntValue)
                })
                .unwrap_or(0);

            let uuid =
                display_uuid(display_id).unwrap_or_else(|| format!("display-{display_id}-{index}"));

            #[allow(unused_mut)]
            let mut geometry = DisplayGeometry {
                uuid,
                display_id,
                name,
                frame,
                visible_frame,
                scale,
                safe_area_top,
                aux_top_left_width,
                aux_top_right_width,
                is_primary: index == 0,
            };
            // Stage test sessions run on a notch-less virtual display; harness builds may inject
            // the built-in panel's notch metrics there. Never compiled into production.
            #[cfg(feature = "harness")]
            if index == 0
                && let Some(sim) = simulated_notch()
            {
                sim.apply(&mut geometry);
            }
            out.push(geometry);
        }

        out
    }

    /// `GLANCE_SIMULATED_NOTCH`, read once per process (harness builds only).
    #[cfg(feature = "harness")]
    fn simulated_notch() -> Option<glance_core::display::SimulatedNotch> {
        use glance_core::display::SimulatedNotch;
        static SIM: std::sync::OnceLock<Option<SimulatedNotch>> = std::sync::OnceLock::new();
        *SIM.get_or_init(|| {
            std::env::var(SimulatedNotch::ENV)
                .ok()
                .and_then(|v| SimulatedNotch::parse(&v))
        })
    }

    /// Computes hardware notch geometry (or non-notched fallback) for the active primary screen.
    pub fn primary_notch_geometry(mtm: MainThreadMarker) -> NotchGeometry {
        let displays = connected_displays(mtm);
        displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
            .map(NotchGeometry::from_display)
            .unwrap_or_else(NotchGeometry::fallback)
    }

    /// Resolves the persistent ColorSync UUID of the currently active/focused display
    /// (`NSScreen::mainScreen`), used for `auto_switch_display` fallback tracking.
    pub fn active_display_uuid(mtm: MainThreadMarker) -> Option<String> {
        let screen = NSScreen::mainScreen(mtm)?;
        let screen_number_key = NSString::from_str("NSScreenNumber");
        let display_id = screen
            .deviceDescription()
            .objectForKey(&screen_number_key)
            .and_then(|obj| {
                obj.downcast_ref::<NSNumber>()
                    .map(NSNumber::unsignedIntValue)
            })?;
        display_uuid(display_id)
    }

    /// Convenience main-thread wrapper for [`active_display_uuid`].
    pub fn current_active_display_uuid() -> Option<String> {
        MainThreadMarker::new().and_then(active_display_uuid)
    }

    /// Convenience main-thread wrapper for callers outside `glance-macos` so `objc2`
    /// types never leak across the crate seam. Returns an empty list if called off
    /// the macOS main thread.
    pub fn current_displays() -> Vec<DisplayGeometry> {
        MainThreadMarker::new()
            .map(connected_displays)
            .unwrap_or_default()
    }

    /// Installs a screen-parameter observer when invoked on the macOS main thread.
    pub fn install_screen_change_observer(
        on_change: impl Fn(Vec<DisplayGeometry>) + 'static,
    ) -> Option<DisplayObserver> {
        MainThreadMarker::new().map(|mtm| DisplayObserver::new(mtm, on_change))
    }

    /// RAII observer for `NSApplicationDidChangeScreenParametersNotification`.
    ///
    /// Automatically unregisters from `NSNotificationCenter` on drop so zero observer
    /// handles leak across reloads or shutdown.
    pub struct DisplayObserver {
        token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl DisplayObserver {
        /// Starts observing screen parameter changes on the main operation queue.
        pub fn new(
            _mtm: MainThreadMarker,
            on_change: impl Fn(Vec<DisplayGeometry>) + 'static,
        ) -> Self {
            let center = NSNotificationCenter::defaultCenter();
            let queue = NSOperationQueue::mainQueue();
            let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(mtm) = MainThreadMarker::new() {
                        on_change(connected_displays(mtm));
                    }
                }))
                .is_err()
                {
                    // Never allow a Rust panic to unwind across the Objective-C FFI boundary.
                }
            });

            // SAFETY: `NSApplicationDidChangeScreenParametersNotification` is a static AppKit
            // notification name constant, and `addObserverForName_object_queue_usingBlock`
            // copies the provided block and returns an opaque observer token we remove on Drop.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSApplicationDidChangeScreenParametersNotification),
                    None,
                    Some(&queue),
                    &block,
                )
            };

            Self { token }
        }
    }

    impl Drop for DisplayObserver {
        fn drop(&mut self) {
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: `self.token` was returned by `addObserverForName_object_queue_usingBlock`
            // on `NSNotificationCenter::defaultCenter()` and has not been removed yet.
            unsafe {
                center.removeObserver(self.token.as_ref());
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    DisplayObserver, active_display_uuid, connected_displays, current_active_display_uuid,
    current_displays, display_uuid, install_screen_change_observer, main_display_id,
    primary_notch_geometry,
};
