//! Purely event-driven macOS battery & Low Power Mode monitor via IOKit + Foundation.
//!
//! Zero polling timers: attaches `IOPSNotificationCreateRunLoopSource` directly to
//! `CFRunLoop::main()` and observes `NSProcessInfoPowerStateDidChangeNotification` on
//! `NSNotificationCenter::defaultCenter()` (`NSOperationQueue::mainQueue()`), with strict
//! RAII teardown on drop so zero run-loop sources, observer tokens, or contexts leak.

use glance_core::battery::BatterySnapshot;

/// Pure representation of one IOKit power-source description dictionary for unit testing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawPowerSource<'a> {
    pub source_type: Option<&'a str>,
    pub is_present: Option<bool>,
    pub current_capacity: Option<i32>,
    pub max_capacity: Option<i32>,
    pub power_source_state: Option<&'a str>,
    pub is_charging: bool,
    pub time_to_full_mins: Option<i32>,
}

/// Parses an iterator of IOKit power sources, selecting strictly `"InternalBattery"`
/// (ignoring UPS units and external accessories) and returning `None` on desktop Macs.
pub fn parse_power_sources<'a>(
    sources: impl IntoIterator<Item = RawPowerSource<'a>>,
    is_low_power: bool,
) -> Option<BatterySnapshot> {
    for src in sources {
        if src.source_type != Some("InternalBattery") {
            continue;
        }
        if src.is_present == Some(false) {
            continue;
        }
        let current = src.current_capacity?;
        let max = src.max_capacity?;
        if max <= 0 {
            continue;
        }
        let pct_f = (f64::from(current) * 100.0 / f64::from(max))
            .round()
            .clamp(0.0, 100.0);
        let level_pct = pct_f as u8;
        let is_plugged = src.power_source_state == Some("AC Power") || src.is_charging;
        let minutes_to_full = src
            .time_to_full_mins
            .filter(|&mins| src.is_charging && mins > 0)
            .map(|mins| mins as u32);

        return Some(BatterySnapshot::new(
            level_pct,
            is_plugged,
            src.is_charging,
            is_low_power,
            minutes_to_full,
        ));
    }
    None
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use block2::RcBlock;
    use glance_core::battery::BatterySnapshot;
    use glance_core::platform::PlatformEvent;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_core_foundation::{
        CFArray, CFBoolean, CFDictionary, CFIndex, CFNumber, CFRetained, CFRunLoop,
        CFRunLoopSource, CFString, CFType, kCFRunLoopDefaultMode,
    };
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSProcessInfo,
        NSProcessInfoPowerStateDidChangeNotification,
    };

    use super::{RawPowerSource, parse_power_sources};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSNotificationCreateRunLoopSource(
            callback: unsafe extern "C" fn(*mut c_void),
            context: *mut c_void,
        ) -> Option<NonNull<CFRunLoopSource>>;
        fn IOPSCopyPowerSourcesInfo() -> Option<NonNull<CFType>>;
        fn IOPSCopyPowerSourcesList(blob: &CFType) -> Option<NonNull<CFArray>>;
        fn IOPSGetPowerSourceDescription(
            blob: &CFType,
            ps: &CFType,
        ) -> Option<NonNull<CFDictionary>>;
    }

    /// Reads the live macOS Low Power Mode state from `NSProcessInfo`.
    pub fn is_low_power_mode_enabled() -> bool {
        NSProcessInfo::processInfo().isLowPowerModeEnabled()
    }

    fn dict_value<'a>(dict: &'a CFDictionary, key: &str) -> Option<&'a CFType> {
        let cf_key = CFString::from_str(key);
        // SAFETY: `cf_key` is a valid `CFStringRef` and `dict` is a valid borrowed
        // `CFDictionaryRef` whose backing `blob` remains live for `'a`.
        let raw = unsafe { dict.value(std::ptr::from_ref(&*cf_key).cast()) };
        let nn = NonNull::new(raw.cast_mut())?;
        // SAFETY: Non-null values in IOKit power-source dictionaries are CoreFoundation `CFType`
        // objects valid for the lifetime `'a` of `dict`.
        Some(unsafe { nn.cast::<CFType>().as_ref() })
    }

    fn dict_string(dict: &CFDictionary, key: &str) -> Option<String> {
        dict_value(dict, key)?
            .downcast_ref::<CFString>()
            .map(ToString::to_string)
    }

    fn dict_bool(dict: &CFDictionary, key: &str) -> Option<bool> {
        dict_value(dict, key)?
            .downcast_ref::<CFBoolean>()
            .map(CFBoolean::as_bool)
    }

    fn dict_i32(dict: &CFDictionary, key: &str) -> Option<i32> {
        let num = dict_value(dict, key)?.downcast_ref::<CFNumber>()?;
        num.as_i32()
            .or_else(|| num.as_f64().map(|v| v.round() as i32))
    }

    /// Queries the current internal MacBook battery snapshot via IOKit + `NSProcessInfo`.
    ///
    /// Returns `None` cleanly on desktop Macs without an internal battery.
    pub fn current_battery_snapshot() -> Option<BatterySnapshot> {
        let is_low_power = is_low_power_mode_enabled();

        // SAFETY: `IOPSCopyPowerSourcesInfo` follows the CoreFoundation Copy rule (+1 retained).
        let blob = unsafe { IOPSCopyPowerSourcesInfo().map(|p| CFRetained::from_raw(p)) }?;
        // SAFETY: `IOPSCopyPowerSourcesList` follows the CoreFoundation Copy rule (+1 retained)
        // and borrows `blob` only for the call duration.
        let list = unsafe { IOPSCopyPowerSourcesList(&blob).map(|p| CFRetained::from_raw(p)) }?;

        let count = list.count();
        for idx in 0..count {
            // SAFETY: `0 <= idx < list.count()` is in bounds for `list`.
            let raw_ps = unsafe { list.value_at_index(idx as CFIndex) };
            let Some(ps_nn) = NonNull::new(raw_ps.cast_mut()) else {
                continue;
            };
            // SAFETY: Elements of `IOPSCopyPowerSourcesList` are non-null `CFType` objects
            // retained by `list` for the duration of this loop.
            let ps = unsafe { ps_nn.cast::<CFType>().as_ref() };

            // SAFETY: `IOPSGetPowerSourceDescription` follows the Get rule (unretained pointer
            // owned by `blob`); we borrow it strictly while `blob` is live on this stack frame.
            let Some(dict_ptr) = (unsafe { IOPSGetPowerSourceDescription(&blob, ps) }) else {
                continue;
            };
            // SAFETY: `dict_ptr` is non-null and valid while `blob` remains alive.
            let dict = unsafe { dict_ptr.as_ref() };

            let source_type = dict_string(dict, "Type");
            let power_state = dict_string(dict, "Power Source State");
            let raw = RawPowerSource {
                source_type: source_type.as_deref(),
                is_present: dict_bool(dict, "Is Present"),
                current_capacity: dict_i32(dict, "Current Capacity"),
                max_capacity: dict_i32(dict, "Max Capacity"),
                power_source_state: power_state.as_deref(),
                is_charging: dict_bool(dict, "Is Charging").unwrap_or(false),
                time_to_full_mins: dict_i32(dict, "Time to Full Charge"),
            };

            if let Some(snapshot) = parse_power_sources([raw], is_low_power) {
                return Some(snapshot);
            }
        }

        None
    }

    type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

    struct MonitorDedupe {
        last_snapshot: Option<BatterySnapshot>,
        last_low_power: Option<bool>,
    }

    struct IopsCallbackContext {
        alive: Arc<AtomicBool>,
        dedupe: Arc<Mutex<MonitorDedupe>>,
        on_event: EventSink,
    }

    unsafe extern "C" fn iops_callback(context: *mut c_void) {
        if context.is_null() {
            return;
        }
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `context` was created with `Box::into_raw` in `BatteryMonitor::new`
            // and remains valid until `BatteryMonitor::drop` removes, invalidates, and drops
            // the `CFRunLoopSource` on the main thread before reclaiming the allocation.
            let ctx = unsafe { &*(context as *const IopsCallbackContext) };
            if !ctx.alive.load(Ordering::Acquire) {
                return;
            }
            let next = current_battery_snapshot();
            let should_emit = match ctx.dedupe.lock() {
                Ok(mut guard) => {
                    if guard.last_snapshot == next {
                        false
                    } else {
                        guard.last_snapshot = next;
                        guard.last_low_power =
                            next.map(|s| s.is_low_power).or(guard.last_low_power);
                        true
                    }
                }
                Err(_) => false,
            };
            if should_emit {
                (ctx.on_event)(PlatformEvent::BatteryUpdated(next));
            }
        }))
        .is_err()
        {
            // Never allow a Rust panic to unwind across the C/IOKit FFI boundary.
        }
    }

    /// Main-thread RAII monitor streaming IOKit battery updates and Low Power Mode changes
    /// with zero polling timers.
    pub struct BatteryMonitor {
        _mtm: MainThreadMarker,
        initial_snapshot: Option<BatterySnapshot>,
        alive: Arc<AtomicBool>,
        run_loop: CFRetained<CFRunLoop>,
        source: Option<CFRetained<CFRunLoopSource>>,
        context_ptr: *mut IopsCallbackContext,
        lpm_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl BatteryMonitor {
        /// Installs the IOKit `CFRunLoopSource` on `CFRunLoop::main()` and observes
        /// `NSProcessInfoPowerStateDidChangeNotification` on `NSOperationQueue::mainQueue()`.
        pub fn new(
            mtm: MainThreadMarker,
            on_event: impl Fn(PlatformEvent) + Send + Sync + 'static,
        ) -> Option<Self> {
            let run_loop = CFRunLoop::main()?;
            let initial_snapshot = current_battery_snapshot();
            let initial_low_power = initial_snapshot
                .map(|s| s.is_low_power)
                .unwrap_or_else(is_low_power_mode_enabled);

            let alive = Arc::new(AtomicBool::new(true));
            let dedupe = Arc::new(Mutex::new(MonitorDedupe {
                last_snapshot: initial_snapshot,
                last_low_power: Some(initial_low_power),
            }));
            let on_event: EventSink = Arc::new(on_event);

            let context_ptr = Box::into_raw(Box::new(IopsCallbackContext {
                alive: Arc::clone(&alive),
                dedupe: Arc::clone(&dedupe),
                on_event: Arc::clone(&on_event),
            }));

            // SAFETY: `IOPSNotificationCreateRunLoopSource` follows the Create rule (+1 retained)
            // and stores `context_ptr` for delivery on `CFRunLoop::main()`; if creation fails we
            // reclaim `context_ptr` immediately below.
            let Some(source) = (unsafe {
                IOPSNotificationCreateRunLoopSource(iops_callback, context_ptr.cast())
                    .map(|p| CFRetained::from_raw(p))
            }) else {
                // SAFETY: Creation failed so IOKit retains no reference to `context_ptr`.
                unsafe {
                    drop(Box::from_raw(context_ptr));
                }
                return None;
            };

            // SAFETY: `kCFRunLoopDefaultMode` is a static CoreFoundation mode constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            run_loop.add_source(Some(&source), mode);

            let lpm_alive = Arc::clone(&alive);
            let lpm_dedupe = Arc::clone(&dedupe);
            let lpm_sink = Arc::clone(&on_event);
            let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !lpm_alive.load(Ordering::Acquire) {
                        return;
                    }
                    let enabled = is_low_power_mode_enabled();
                    let should_emit = match lpm_dedupe.lock() {
                        Ok(mut guard) => {
                            if guard.last_low_power == Some(enabled) {
                                false
                            } else {
                                guard.last_low_power = Some(enabled);
                                if let Some(ref mut snap) = guard.last_snapshot {
                                    snap.is_low_power = enabled;
                                }
                                true
                            }
                        }
                        Err(_) => false,
                    };
                    if should_emit {
                        lpm_sink(PlatformEvent::LowPowerModeChanged { enabled });
                    }
                }))
                .is_err()
                {
                    // Never allow a Rust panic to unwind across the Objective-C FFI boundary.
                }
            });

            let center = NSNotificationCenter::defaultCenter();
            let queue = NSOperationQueue::mainQueue();
            // SAFETY: `NSProcessInfoPowerStateDidChangeNotification` is a static Foundation
            // notification name constant; `center` copies `block` and returns an opaque token
            // unregistered in `Drop`.
            let lpm_token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSProcessInfoPowerStateDidChangeNotification),
                    None,
                    Some(&queue),
                    &block,
                )
            };

            Some(Self {
                _mtm: mtm,
                initial_snapshot,
                alive,
                run_loop,
                source: Some(source),
                context_ptr,
                lpm_token,
            })
        }

        /// Returns the initial battery snapshot captured at monitor creation.
        pub const fn initial_snapshot(&self) -> Option<BatterySnapshot> {
            self.initial_snapshot
        }

        /// Returns `true` while the underlying IOKit `CFRunLoopSource` is valid and attached.
        pub fn is_source_valid(&self) -> bool {
            self.source.as_ref().is_some_and(|s| s.is_valid())
        }
    }

    impl Drop for BatteryMonitor {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Release);

            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: `self.lpm_token` was returned by `addObserverForName_object_queue_usingBlock`
            // on `NSNotificationCenter::defaultCenter()` and has not been removed yet.
            unsafe {
                center.removeObserver(self.lpm_token.as_ref());
            }

            if let Some(source) = self.source.take() {
                // SAFETY: `kCFRunLoopDefaultMode` is a static CoreFoundation mode constant.
                let mode = unsafe { kCFRunLoopDefaultMode };
                self.run_loop.remove_source(Some(&source), mode);
                source.invalidate();
                drop(source);
            }

            // SAFETY: `self.context_ptr` was allocated via `Box::into_raw` in `BatteryMonitor::new`;
            // the `CFRunLoopSource` has been removed, invalidated, and released on the main thread
            // so no IOKit callback can ever dereference this pointer again.
            unsafe {
                drop(Box::from_raw(self.context_ptr));
            }
        }
    }

    /// Convenience main-thread installer so `objc2` types never leak across the crate seam.
    pub fn install_battery_monitor(
        on_event: impl Fn(PlatformEvent) + Send + Sync + 'static,
    ) -> Option<BatteryMonitor> {
        MainThreadMarker::new().and_then(|mtm| BatteryMonitor::new(mtm, on_event))
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    BatteryMonitor, current_battery_snapshot, install_battery_monitor, is_low_power_mode_enabled,
};
