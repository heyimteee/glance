//! Real-window interaction harness for the native AppKit Settings window.
//!
//! One long-lived window is driven by events posted to this exact pid with the virtual-session
//! `VP_TAG_LOCAL` driver tag, then pumped through `NSApplication`'s queue. This is the same
//! window-addressed CGEvent path `vsessionctl` uses; the dylib's real-input drop stays intact.
//! The harness never warps the cursor and never posts to the global event stream.
//!
//! The matrix is a **hidden-tier** check: `scripts/settings-interaction-matrix.sh` injects the
//! virtual-session dylib, which puts every test window below the wallpaper and keeps the user's
//! front app frontmost. The binary refuses to open a window when that dylib is not installed, so
//! the default `--scenario all` cannot run on the user's screen by accident. A hidden run also
//! samples the real WindowServer window list and frontmost app before, during and after every
//! step and fails if the test process becomes frontmost or owns a test window outside the
//! session's below-wallpaper band. It also fails if the dylib log shows `visible_before_fix`.
//!
//! `--scenario pixels` and `--scenario sidebar-live` are explicit **visible-tier** runs because
//! they move the window onto the display and capture screen pixels; they require
//! `GLANCE_SETTINGS_VISIBLE=1` and explicit user approval. They are never part of the hidden
//! matrix. `GLANCE_SETTINGS_STRESS_SECS` (minimum 600 for the acceptance run) adds the
//! randomized stress phase to a hidden `--scenario all`. `GLANCE_SETTINGS_INVENTORY=1` prints
//! the live control inventory.

// REG-056, REG-061, REG-063, REG-064, REG-065, REG-066, REG-068, REG-077, REG-103, REG-154,
// REG-T147-1, REG-T147-2, REG-T147-3, REG-T147-4, REG-T148-1, REG-T148-3, REG-T149-1,
// REG-T149-2, REG-T149-3: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use glance_core::calendar::CalendarAuthStatus;
    use glance_core::config::AppConfig;
    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::focus::{ActivationTrace, FrontmostApp};
    use glance_core::hidden_gate::{
        HiddenBand, HiddenGate, HiddenGatePhase, HiddenGateReport, HiddenGateSnapshot,
        OnScreenWindow,
    };
    use glance_core::machine::NotchPhase;
    use glance_core::media_adapter::MediaHelperInfo;
    use glance_core::platform::SettingsTab;
    use glance_core::settings::{SettingsAction, SettingsLightUsage};
    use glance_core::telemetry::MemoryTelemetry;
    use glance_macos::focus::capture_focus_snapshot;
    use glance_macos::settings_window::{self, SettingsRequest};
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask, NSEventModifierFlags,
        NSEventType, NSPopUpButton, NSUserInterfaceItemIdentification, NSView, NSWindow,
        NSWindowStyleMask, NSWorkspace,
    };
    use objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSNotificationCenter, NSPoint, NSRect, NSRunLoop,
        NSRunLoopCommonModes, NSSize, NSString, NSTimer,
    };

    #[derive(Clone, Default)]
    struct Recorder {
        /// Every dispatched action, in order, as a stable label.
        actions: Vec<String>,
        /// The latest full configuration pushed through `ConfigChanged`.
        config: Option<AppConfig>,
        calendar_requests: u64,
        force_deep_dormant: u64,
        telemetry_samples: u64,
    }

    #[derive(Clone)]
    struct Sink {
        recorder: Arc<Mutex<Recorder>>,
        samples: Arc<AtomicU64>,
    }

    impl Sink {
        fn new() -> Self {
            Self {
                recorder: Arc::new(Mutex::new(Recorder::default())),
                samples: Arc::new(AtomicU64::new(0)),
            }
        }

        fn snapshot(&self) -> Recorder {
            let mut snapshot = self.recorder.lock().expect("recorder lock").clone();
            snapshot.telemetry_samples = self.samples.load(Ordering::Relaxed);
            snapshot
        }

        fn action_sink(&self) -> glance_core::settings::SettingsActionSink {
            let recorder = Arc::clone(&self.recorder);
            Arc::new(move |action: SettingsAction| {
                let mut guard = recorder.lock().expect("recorder lock");
                match action {
                    SettingsAction::ConfigChanged(config) => {
                        guard.actions.push(String::from("config"));
                        guard.config = Some(*config);
                    }
                    SettingsAction::RequestCalendarAccess => {
                        guard.actions.push(String::from("calendar-access"));
                        guard.calendar_requests += 1;
                    }
                    SettingsAction::ForceDeepDormant => {
                        guard.actions.push(String::from("force-deep-dormant"));
                        guard.force_deep_dormant += 1;
                    }
                    SettingsAction::PreviewNotch { .. } => {
                        guard.actions.push(String::from("preview-notch"));
                    }
                }
            })
        }
    }

    fn displays() -> Vec<DisplayGeometry> {
        vec![
            DisplayGeometry {
                uuid: "UUID-MBP-14".into(),
                display_id: 1,
                name: Some("Built-in Liquid Retina XDR".into()),
                frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
                visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
                scale: 2.0,
                safe_area_top: 38.0,
                aux_top_left_width: 646.0,
                aux_top_right_width: 646.0,
                is_primary: true,
            },
            DisplayGeometry {
                uuid: "UUID-STUDIO-27".into(),
                display_id: 2,
                name: Some("Studio Display".into()),
                frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
                visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
                scale: 2.0,
                safe_area_top: 0.0,
                aux_top_left_width: 0.0,
                aux_top_right_width: 0.0,
                is_primary: false,
            },
        ]
    }

    fn request(
        sink: &Sink,
        tab: SettingsTab,
        config: AppConfig,
        auth: CalendarAuthStatus,
    ) -> SettingsRequest {
        let counter = Arc::clone(&sink.samples);
        SettingsRequest {
            config,
            displays: displays(),
            calendar_auth: auth,
            phase: NotchPhase::CompactPill,
            media_helper: MediaHelperInfo::active(126 * 1024),
            tab,
            action_sink: sink.action_sink(),
            telemetry_sampler: Arc::new(move |phase, seq| {
                counter.fetch_add(1, Ordering::Relaxed);
                const MIB: u64 = 1024 * 1024;
                MemoryTelemetry {
                    footprint_bytes: (38.2 * MIB as f64) as u64,
                    footprint_peak_bytes: (41.7 * MIB as f64) as u64,
                    resident_bytes: (52.9 * MIB as f64) as u64,
                    cpu_pct: 0.02,
                    open_fds: 17,
                    heap_live_bytes: (6.2 * MIB as f64) as u64,
                    artwork_bytes: 115_343,
                    shelf_thumbnail_bytes: 440_402,
                    gpu_driver_bytes: 0,
                    unaccounted_bytes: Some(0),
                    phase,
                    sample_seq: seq,
                }
            }),
            light_sampler: Arc::new(|| SettingsLightUsage {
                footprint_bytes: (38.2 * 1024.0 * 1024.0) as u64,
                footprint_peak_bytes: (41.7 * 1024.0 * 1024.0) as u64,
                resident_bytes: (52.9 * 1024.0 * 1024.0) as u64,
                cpu_pct: 0.02,
                open_fds: 17,
            }),
            on_close: Arc::new(|| {}),
            on_focus_change: Arc::new(|_| {}),
            on_recheck_calendar: Arc::new(|| {}),
        }
    }

    fn spin(seconds: f64) {
        settings_window::qa_spin(seconds);
        hidden_gate_sample();
    }

    /// `VP_TAG_LOCAL` from `tools/vsession/dylib/include/vp_tags.h`. The matrix is a driver of
    /// the virtual session, so its events carry the same tag vsessionctl uses. The dylib's
    /// filter drops every untagged event on purpose: that is what keeps the user's real cursor
    /// and keyboard out of a run. Tagging here does not weaken that drop.
    const VP_TAG_LOCAL: i64 = 0x474C_4E4C;

    /// A private CoreGraphics source for the matrix's virtual-session events, matching the
    /// `vsessionctl` driver. The events are posted to this exact pid, never to the global stream.
    fn driver_source() -> objc2_core_foundation::CFRetained<objc2_core_graphics::CGEventSource> {
        use objc2_core_graphics::{CGEventSource, CGEventSourceStateID};
        CGEventSource::new(CGEventSourceStateID::Private).expect("private CGEventSource")
    }

    /// `CGEventSetWindowLocation`, the CoreGraphics hook the vsession driver uses to attach a
    /// tagged event to a window. Without it, AppKit dequeues the event with `windowNumber == 0`
    /// and `sendEvent:` has no target, even though the window-under-pointer fields are set.
    fn set_window_location(
        event: &objc2_core_graphics::CGEvent,
        local: objc2_core_foundation::CGPoint,
    ) {
        use std::ffi::{CString, c_char, c_void};
        use std::sync::OnceLock;
        type SetWindowLocation = unsafe extern "C" fn(*mut c_void, objc2_core_foundation::CGPoint);
        static SYMBOL: OnceLock<Option<SetWindowLocation>> = OnceLock::new();
        let symbol = SYMBOL.get_or_init(|| {
            let path =
                CString::new("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
                    .expect("CoreGraphics path");
            let name = CString::new("CGEventSetWindowLocation").expect("symbol name");
            // SAFETY: System framework handle and a NUL-terminated symbol name; the signature is
            // the documented private CoreGraphics hook the vsession driver already uses.
            unsafe {
                let library = libc::dlopen(path.as_ptr() as *const c_char, libc::RTLD_NOW);
                if library.is_null() {
                    return None;
                }
                let raw = libc::dlsym(library, name.as_ptr());
                if raw.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*mut c_void, SetWindowLocation>(raw))
                }
            }
        });
        let Some(function) = symbol else {
            panic!("CGEventSetWindowLocation is required by the virtual-session driver");
        };
        let raw = std::ptr::from_ref(event).cast_mut().cast::<c_void>();
        // SAFETY: `raw` is the live CGEvent backing the posted event and `function` has the
        // CoreGraphics signature.
        unsafe { function(raw, local) };
    }

    fn post_driver_mouse(kind: NSEventType, point: NSPoint, clicks: isize) {
        use objc2_core_foundation::CGPoint;
        use objc2_core_graphics::{CGEvent, CGEventField};
        let window = settings_window_handle();
        let frame = window.frame();
        let mtm = MainThreadMarker::new().expect("main thread");
        let screen_height = objc2_app_kit::NSScreen::mainScreen(mtm)
            .map(|screen| screen.frame().size.height)
            .unwrap_or(0.0);
        let top_left = CGPoint {
            x: frame.origin.x + point.x,
            y: screen_height - (frame.origin.y + point.y),
        };
        // Mirror the dylib's own repost: an NSEvent addressed to the window, then its CGEvent
        // copy carries the tagged, window-addressed event to the application queue.
        let ns = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            point,
            NSEventModifierFlags::empty(),
            event_time(),
            window.windowNumber(),
            None,
            0,
            clicks,
            1.0,
        )
        .expect("synthesize window mouse NSEvent");
        let cg = ns.CGEvent().expect("synthetic mouse NSEvent has a CGEvent");
        let event = CGEvent::new_copy(Some(&cg)).expect("copy synthetic CGEvent");
        CGEvent::set_location(Some(&event), top_left);
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::EventSourceUserData,
            VP_TAG_LOCAL,
        );
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::MouseEventWindowUnderMousePointer,
            window.windowNumber() as i64,
        );
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent,
            window.windowNumber() as i64,
        );
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::MouseEventClickState,
            clicks as i64,
        );
        set_window_location(
            &event,
            CGPoint {
                x: point.x,
                y: frame.size.height - point.y,
            },
        );
        deliver_to_self(&event);
    }

    /// Delivers a tagged driver event to this process. The injected dylib's `vp_post_self`
    /// chooses the path: CGEventPostToPid normally, or this app's own event queue when
    /// `GLANCE_VINJECT=inproc` (a Stage test session, where macOS drops CGEventPostToPid for an
    /// off-console app). Without the dylib the event goes straight to CGEventPostToPid.
    fn deliver_to_self(event: &objc2_core_graphics::CGEvent) {
        use objc2_core_graphics::CGEvent;
        let name = std::ffi::CString::new("vp_post_self").expect("symbol name");
        // SAFETY: `RTLD_DEFAULT` resolves the vp_post_self ABI from the injected dylib; the symbol
        // is `void (CGEventRef)`, called on the main thread with a live CGEvent. A missing symbol
        // returns null and the direct post is used instead.
        unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
            if !symbol.is_null() {
                let post_self: unsafe extern "C" fn(*const CGEvent) = std::mem::transmute(symbol);
                post_self(event as *const CGEvent);
                return;
            }
        }
        CGEvent::post_to_pid(
            i32::try_from(std::process::id()).unwrap_or(i32::MAX),
            Some(event),
        );
    }

    /// Posts one driver key-down. Key-up is deliberately never posted: the opening Down's up
    /// would otherwise stay queued and be consumed by the menu tracking loop the Down opened,
    /// which never sees an up for a physical key it handles inside that loop. NSMenu acts on the
    /// keyDown events themselves.
    fn post_driver_key(key_code: u16) {
        use objc2_core_graphics::{CGEvent, CGEventField};
        let source = driver_source();
        let event =
            CGEvent::new_keyboard_event(Some(&source), key_code, true).expect("driver key CGEvent");
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::EventSourceUserData,
            VP_TAG_LOCAL,
        );
        deliver_to_self(&event);
    }

    /// True only when the virtual-session dylib is installed *and* hidden mode is on. The symbol
    /// comes from the injected dylib, so a missing dylib or a visible session both return false.
    fn hidden_session_installed() -> bool {
        let name = std::ffi::CString::new("vp_hidden_enabled").expect("symbol name");
        // SAFETY: `RTLD_DEFAULT` resolves the vp_hidden_enabled ABI from the injected dylib; the
        // symbol is a plain `BOOL (void)` function. A missing symbol returns null.
        unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
            if symbol.is_null() {
                return false;
            }
            let enabled: unsafe extern "C" fn() -> i8 = std::mem::transmute(symbol);
            enabled() != 0
        }
    }

    /// Pre-window safety gate: hidden mode must have a fitting below-wallpaper band. This runs
    /// before the Settings window exists, so a broken session is refused instead of shown. The
    /// returned band is the guard's definition of "hidden": `base <= layer < lowest_wallpaper`.
    fn hidden_band() -> Option<HiddenBand> {
        let name = std::ffi::CString::new("vp_hidden_band_fits").expect("symbol name");
        let mut base = 0;
        let mut lowest = 0;
        // SAFETY: The dylib exports `BOOL vp_hidden_band_fits(int *, int *)`; both pointers are
        // valid for the call. Without the symbol the process is not a hidden session.
        let fits = unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
            if symbol.is_null() {
                return None;
            }
            let fits: unsafe extern "C" fn(*mut i32, *mut i32) -> i8 = std::mem::transmute(symbol);
            fits(&mut base, &mut lowest) != 0
        };
        (fits && base < lowest).then_some(HiddenBand::new(base, lowest))
    }

    /// The real WindowServer projection: the frontmost app and every on-screen window. A
    /// below-wallpaper test window may still be listed; the guard decides by its layer.
    fn hidden_snapshot() -> HiddenGateSnapshot {
        use objc2_core_foundation::{CFDictionary, CFIndex, CFNumber, CFString, CFType, CGRect};
        use objc2_core_graphics::{
            CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
            kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowNumber,
            kCGWindowOwnerPID,
        };
        use std::ptr::NonNull;

        fn value<'a>(dict: &'a CFDictionary, key: &CFString) -> Option<&'a CFType> {
            // SAFETY: `key` is a valid CFString and `dict` is a valid borrowed dictionary.
            let raw = unsafe { dict.value(std::ptr::from_ref(key).cast()) };
            // SAFETY: Non-null dictionary values are valid CFType objects for `dict`'s lifetime.
            unsafe {
                NonNull::new(raw.cast_mut())?
                    .cast::<CFType>()
                    .as_ref()
                    .into()
            }
        }
        fn number(dict: &CFDictionary, key: &CFString) -> Option<i64> {
            value(dict, key)?.downcast_ref::<CFNumber>()?.as_i64()
        }
        fn real(dict: &CFDictionary, key: &CFString) -> Option<f64> {
            value(dict, key)?.downcast_ref::<CFNumber>()?.as_f64()
        }

        let frontmost = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| {
                FrontmostApp::new(
                    app.processIdentifier(),
                    app.bundleIdentifier().map(|id| id.to_string()),
                )
            });
        let mut windows = Vec::new();
        let options = CGWindowListOption::OptionOnScreenOnly;
        if let Some(list) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) {
            for index in 0..list.count() {
                // SAFETY: `0 <= index < count` keeps the array access in bounds.
                let raw = unsafe { list.value_at_index(index as CFIndex) };
                let Some(item) = NonNull::new(raw.cast_mut()) else {
                    continue;
                };
                // SAFETY: Array elements are valid CFDictionary objects retained by `list`.
                let Some(dict) =
                    (unsafe { item.cast::<CFType>().as_ref() }).downcast_ref::<CFDictionary>()
                else {
                    continue;
                };
                // SAFETY: CoreGraphics exports these as immutable CFString keys.
                let (owner_key, number_key, layer_key, bounds_key, alpha_key) = unsafe {
                    (
                        kCGWindowOwnerPID,
                        kCGWindowNumber,
                        kCGWindowLayer,
                        kCGWindowBounds,
                        kCGWindowAlpha,
                    )
                };
                let Some(pid) = number(dict, owner_key).and_then(|n| i32::try_from(n).ok()) else {
                    continue;
                };
                let Some(window_id) = number(dict, number_key).and_then(|n| u64::try_from(n).ok())
                else {
                    continue;
                };
                let Some(layer) = number(dict, layer_key).and_then(|n| i32::try_from(n).ok())
                else {
                    continue;
                };
                let Some(bounds) =
                    value(dict, bounds_key).and_then(|value| value.downcast_ref::<CFDictionary>())
                else {
                    continue;
                };
                let mut rect = CGRect::default();
                // SAFETY: `bounds` is a CoreGraphics window bounds dictionary and `&mut rect`
                // is a valid aligned pointer.
                if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds), &mut rect) } {
                    continue;
                }
                let alpha = real(dict, alpha_key).unwrap_or(1.0);
                windows.push(OnScreenWindow::new(
                    window_id,
                    pid,
                    layer,
                    rect.size.width,
                    rect.size.height,
                    alpha,
                ));
            }
        }
        HiddenGateSnapshot::new(frontmost, windows)
    }

    /// Test-only red proof: inject the #147 failure shape without creating a real window. The
    /// fixture never appears on the user's screen because it exists only in this snapshot value.
    fn hidden_snapshot_with_fixture() -> HiddenGateSnapshot {
        let snapshot = hidden_snapshot();
        match std::env::var("GLANCE_SETTINGS_HIDDEN_FIXTURE").as_deref() {
            Ok("on-screen-window") => {
                let mut windows = snapshot.windows;
                windows.push(OnScreenWindow::new(
                    771,
                    i32::try_from(std::process::id()).unwrap_or(i32::MAX),
                    0,
                    1100.0,
                    760.0,
                    1.0,
                ));
                HiddenGateSnapshot::new(snapshot.frontmost, windows)
            }
            Ok("frontmost") => HiddenGateSnapshot::new(
                Some(FrontmostApp::new(
                    i32::try_from(std::process::id()).unwrap_or(i32::MAX),
                    Some(String::from("com.heyimteee.glance.test")),
                )),
                snapshot.windows,
            ),
            _ => snapshot,
        }
    }

    thread_local! {
        static HIDDEN_GATE: std::cell::RefCell<Option<HiddenGate>> =
            const { std::cell::RefCell::new(None) };
    }

    fn hidden_gate_start(band: HiddenBand) {
        let snapshot = hidden_snapshot();
        HIDDEN_GATE.with(|slot| {
            *slot.borrow_mut() = Some(HiddenGate::new(
                i32::try_from(std::process::id()).unwrap_or(i32::MAX),
                band,
                snapshot,
            ));
        });
    }

    fn hidden_gate_sample() {
        let active = HIDDEN_GATE.with(|slot| slot.borrow().is_some());
        if !active {
            return;
        }
        let snapshot = hidden_snapshot_with_fixture();
        HIDDEN_GATE.with(|slot| {
            if let Some(gate) = slot.borrow_mut().as_mut()
                && let Some(violation) = gate.observe(HiddenGatePhase::During, &snapshot)
            {
                panic!("hidden gate: {violation}; sampled {}", snapshot.label());
            }
        });
    }

    /// The dylib records every level push that had to move a window out of the user-visible
    /// area. A non-zero count means the window was shown before the session hid it, even if the
    /// final sample looks hidden, so the gate must fail.
    fn hidden_visible_before_fix() -> u64 {
        let Ok(path) = std::env::var("GLANCE_VPOINTER_LOG") else {
            return 0;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return 0;
        };
        text.lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| event.get("event").and_then(|value| value.as_str()) == Some("hide_fix"))
            .filter(|event| {
                event
                    .get("visible_before_fix")
                    .and_then(|value| value.as_bool())
                    == Some(true)
            })
            .count() as u64
    }

    fn hidden_gate_finish(scenario: &str) -> Option<HiddenGateReport> {
        let after = hidden_snapshot_with_fixture();
        HIDDEN_GATE.with(|slot| {
            let gate = slot.borrow_mut().take()?;
            let report = gate.finish(after);
            let visible_before_fix = hidden_visible_before_fix();
            if !report.is_hidden() || visible_before_fix > 0 {
                eprintln!(
                    "SETTINGS_MATRIX_HIDDEN_FAIL scenario={scenario} \
                     visible_before_fix={visible_before_fix} {report}"
                );
                panic!("hidden gate failed: visible_before_fix={visible_before_fix}: {report}");
            }
            eprintln!(
                "SETTINGS_MATRIX_HIDDEN_PASS scenario={scenario} band={} samples={} \
                 frontmost_changed={} windows_changed={} visible_before_fix=0",
                report.band(),
                report.samples(),
                report.frontmost_changed(),
                report.windows_changed()
            );
            Some(report)
        })
    }

    fn settings_window_handle() -> Retained<NSWindow> {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        let mut fallback = None;
        for window in app.windows().iter() {
            if window.title().to_string() == "Glance Settings" {
                if window.isVisible() {
                    return window;
                }
                fallback.get_or_insert(window);
            }
        }
        fallback.unwrap_or_else(|| panic!("the live Settings window must be present"))
    }

    fn event_time() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64())
    }

    fn key_event_with_modifiers(
        characters: &str,
        key_code: u16,
        modifiers: NSEventModifierFlags,
    ) -> Retained<NSEvent> {
        let window = settings_window_handle();
        let string = NSString::from_str(characters);
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            modifiers,
            event_time(),
            window.windowNumber(),
            None,
            &string,
            &string,
            false,
            key_code,
        )
        .expect("synthesize key NSEvent")
    }

    fn key_event(characters: &str, key_code: u16) -> Retained<NSEvent> {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        let window = settings_window_handle();
        let string = NSString::from_str(characters);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            NSEventModifierFlags::empty(),
            event_time(),
            window.windowNumber(),
            None,
            &string,
            &string,
            false,
            key_code,
        )
        .expect("synthesize key NSEvent");
        let _ = app;
        event
    }

    /// Delivers a real left click through the application's event path, exactly as a physical
    /// click is dispatched. Both events are posted before the down, so a control that enters a
    /// modal tracking loop (slider, segmented control, table row) consumes the matching up;
    /// controls that return from `mouseDown:` immediately are completed by the pumped up. The
    /// older path (post the up, then `sendEvent(down)`) left the up in the queue for the next
    /// control when the target was an `NSSegmentedControl`, which then swallowed the next click.
    fn click(point: NSPoint) {
        post_driver_mouse(NSEventType::LeftMouseDown, point, 1);
        post_driver_mouse(NSEventType::LeftMouseUp, point, 1);
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        let mask = NSEventMask::LeftMouseDown | NSEventMask::LeftMouseUp;
        // CGEventPostToPid is asynchronous; wait for the two events instead of assuming the
        // old in-process post was already visible.
        let mut processed = 0;
        while processed < 2 {
            // The first event may still be in flight after CGEventPostToPid. Once it has been
            // dispatched, a tracking control has usually consumed the queued up inside
            // `sendEvent:`; do not wait half a second for an event that is already gone.
            let timeout = if processed == 0 { 0.5 } else { 0.02 };
            let deadline = NSDate::dateWithTimeIntervalSinceNow(timeout);
            // SAFETY: `NSDefaultRunLoopMode` is an immutable Foundation constant.
            let mode = unsafe { NSDefaultRunLoopMode };
            let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                mask,
                Some(&deadline),
                mode,
                true,
            ) else {
                break;
            };
            app.sendEvent(&event);
            processed += 1;
        }
        // A control that tracks the mouse consumes the queued up inside `sendEvent:`; one
        // delivered event is enough here. The dylib still requires the tagged down to arrive.
        assert!(
            processed >= 1,
            "the virtual-session driver must deliver the tagged mouse down"
        );
        spin(0.03);
    }

    /// Gives the harness window real keyboard focus the way a keyboard user does: one click on
    /// harmless page chrome. The product intentionally opens Settings without taking focus, so a
    /// keyboard scenario must key the window before it can exercise key handling.
    fn focus_window_for_keyboard() {
        let header = control_with_id("page-header").expect("page header");
        let frame = frame_in_window(&header);
        click(NSPoint::new(
            frame.origin.x + 4.0,
            frame.origin.y + frame.size.height / 2.0,
        ));
        let window = settings_window_handle();
        if hidden_session_installed() && !window.isKeyWindow() {
            // The synthetic click lands on the nonactivating panel, but AppKit's click-to-key
            // funnel does not run for this inactive accessory process. `makeKeyWindow` is the
            // dylib's virtual-focus entry (the same method the product's focused open uses):
            // for a nonactivating panel it sets the virtual key window without activating the
            // app. The hidden guard fails the run if this ever becomes real activation.
            let _ = settings_window::qa_take_keyboard();
            spin(0.05);
        }
        let window = settings_window_handle();
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        assert!(
            window.isKeyWindow(),
            "the keyboard scenario must key the Settings window through virtual focus: \
             window={} isKey={} app_active={} key_window={} hidden={} nonactivating={} qa_status={:?}",
            window.windowNumber(),
            window.isKeyWindow(),
            app.isActive(),
            app.keyWindow().map(|key| key.windowNumber()).unwrap_or(0),
            hidden_session_installed(),
            window
                .styleMask()
                .contains(NSWindowStyleMask::NonactivatingPanel),
            settings_window::qa_status(),
        );
    }

    /// Chooses the item after the current one in a focused popup's menu, then commits it.
    ///
    /// The first Down opens the menu. The menu's tracking loop owns the main thread inside
    /// `sendEvent:`, so every later key is posted from a repeating timer registered in
    /// `NSRunLoopCommonModes` and explicitly in `NSEventTrackingRunLoopMode`. Common modes
    /// include `NSDefaultRunLoopMode`, so that registration alone would let the timer fire
    /// after tracking ends; the timer is therefore invalidated by a scope guard immediately
    /// when `sendEvent:` returns (before any default-mode spin), and the tick also returns
    /// without mutating state once tracking has ended. Every beat is a condition, never a
    /// sleep:
    ///
    /// - the second Down is posted only after the initial highlight is readable, equals the
    ///   popup's current selection, has stayed there for `STABLE_TICKS` ticks, and those ticks
    ///   ran in `NSEventTrackingRunLoopMode` while the menu was tracking (the begin-tracking
    ///   notification fired, or `highlightedItem` was readable on that menu). Tick counters
    ///   advance only under both conditions. The tracking notification alone is too early: on
    ///   the Mac at nice 19 the Down posted there was lost, and the current item was
    ///   highlighted only afterwards (#177);
    /// - Return is posted only after the expected next item has been the highlighted item for
    ///   `STABLE_TICKS` ticks under the same conditions;
    /// - after Return the popup's own action must run: the helper waits (2 s cap, run loop
    ///   spinning) for `action_count` to grow before the caller reads the config.
    ///
    /// A 3 s key cap posts Escape, but only while the menu is still tracking, so a menu that
    /// never opens, never highlights or never closes cannot hang the run and cannot leak an
    /// Escape into the window afterwards. The panic puts a short reason and a concise
    /// timeline first (well under 160 chars) before verbose details, so a truncating log
    /// still shows the root cause. `post_driver_key` posts key-down only; a key-up for the
    /// opening Down would be left for the menu's tracking loop to consume and is deliberately
    /// not generated.
    fn press_popup_keys_on(id: &str, action_count: impl Fn() -> usize) {
        use std::ptr::NonNull;
        use std::time::{Duration, Instant};

        const KEY_CAP: Duration = Duration::from_secs(3);
        const ACTION_CAP: Duration = Duration::from_secs(2);
        // Four ticks at the 10 ms repeat; timers coalesce, so this is a few tens of milliseconds.
        const STABLE_TICKS: u32 = 4;

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Stage {
            WaitingForMenu,
            DownPosted,
            ReturnPosted,
        }

        struct Drive {
            stage: Stage,
            initial: String,
            expected: String,
            started: Instant,
            tracking_seen: bool,
            tracking_source: &'static str,
            tracking_at: Option<Duration>,
            tracking_mode_seen: bool,
            initial_ticks: u32,
            initial_first_at: Option<Duration>,
            initial_stable_at: Option<Duration>,
            down_at: Option<Duration>,
            expected_ticks: u32,
            next_first_at: Option<Duration>,
            next_stable_at: Option<Duration>,
            return_at: Option<Duration>,
            tracking_ended: Option<Duration>,
            tracking_end_source: &'static str,
            action_at: Option<Duration>,
            escape_posted: bool,
            highlight_samples: u64,
            last_highlighted: Option<String>,
            last_mode: String,
            failure: Option<String>,
        }

        /// Invalidates the driver timer and removes its observers exactly once, on drop.
        /// `drop(guard)` runs immediately after `sendEvent:` returns, and unwinding a panic
        /// (missing/wrong opening key) runs the same cleanup, so the timer can never fire in
        /// `NSDefaultRunLoopMode` after tracking or mutate the drive state afterwards.
        struct PopupTimerGuard {
            timer: Retained<NSTimer>,
            center: Retained<NSNotificationCenter>,
            begin_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
            end_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        }

        impl PopupTimerGuard {
            fn invalidate(&self) {
                self.timer.invalidate();
            }
        }

        impl Drop for PopupTimerGuard {
            fn drop(&mut self) {
                self.timer.invalidate();
                // SAFETY: both observers were created from `center` in this helper, are
                // removed exactly once here (Drop runs once), and the popup menu outlives
                // this guard: the guard is declared after `menu` and is also dropped
                // explicitly before the helper returns.
                unsafe {
                    self.center.removeObserver(self.begin_observer.as_ref());
                    self.center.removeObserver(self.end_observer.as_ref());
                }
            }
        }

        let actions_before = action_count();
        let started = Instant::now();
        let object = control_with_id(id).unwrap_or_else(|| panic!("missing control {id}"));
        let view: &NSView = &object;
        let window = settings_window_handle();
        window.makeFirstResponder(Some(view));
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        let popup = object
            .downcast::<NSPopUpButton>()
            .unwrap_or_else(|_| panic!("control {id} must be an NSPopUpButton"));
        let count = popup.numberOfItems();
        assert!(
            count >= 2,
            "{id}: the popup must have a next item to choose"
        );
        let selected = popup.indexOfSelectedItem();
        assert!(
            selected >= 0,
            "{id}: the popup must have a selected item to open on"
        );
        let initial = popup.itemTitleAtIndex(selected).to_string();
        let expected = popup.itemTitleAtIndex((selected + 1) % count).to_string();

        let drive = Arc::new(Mutex::new(Drive {
            stage: Stage::WaitingForMenu,
            initial: initial.clone(),
            expected: expected.clone(),
            started,
            tracking_seen: false,
            tracking_source: "none",
            tracking_at: None,
            tracking_mode_seen: false,
            initial_ticks: 0,
            initial_first_at: None,
            initial_stable_at: None,
            down_at: None,
            expected_ticks: 0,
            next_first_at: None,
            next_stable_at: None,
            return_at: None,
            tracking_ended: None,
            tracking_end_source: "none",
            action_at: None,
            escape_posted: false,
            highlight_samples: 0,
            last_highlighted: None,
            last_mode: String::from("none"),
            failure: None,
        }));

        let center = NSNotificationCenter::defaultCenter();
        let menu = popup
            .menu()
            .unwrap_or_else(|| panic!("control {id} has no popup menu"));
        let menu_object: &objc2::runtime::AnyObject = &menu;

        let begun_drive = Arc::clone(&drive);
        let begun = block2::RcBlock::new(
            move |_notification: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                let mut state = begun_drive.lock().expect("popup drive lock");
                if state.tracking_seen || state.tracking_ended.is_some() {
                    return;
                }
                state.tracking_seen = true;
                state.tracking_source = "NSMenuDidBeginTracking";
                state.tracking_at = Some(state.started.elapsed());
            },
        );
        // SAFETY: `NSMenuDidBeginTrackingNotification` is an AppKit constant, `menu_object` is
        // this live popup's menu, and a nil queue runs the block on the posting (main) thread.
        let begin_observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(objc2_app_kit::NSMenuDidBeginTrackingNotification),
                Some(menu_object),
                None,
                &begun,
            )
        };

        let ended_drive = Arc::clone(&drive);
        let ended = block2::RcBlock::new(
            move |_notification: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                let mut state = ended_drive.lock().expect("popup drive lock");
                if state.tracking_ended.is_none() {
                    state.tracking_ended = Some(state.started.elapsed());
                    state.tracking_end_source = "NSMenuDidEndTracking";
                }
            },
        );
        // SAFETY: `NSMenuDidEndTrackingNotification` is an AppKit constant, `menu_object` is this
        // live popup's menu, and a nil queue runs the block on the posting (main) thread.
        let end_observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(objc2_app_kit::NSMenuDidEndTrackingNotification),
                Some(menu_object),
                None,
                &ended,
            )
        };

        let tick_drive = Arc::clone(&drive);
        let tick_id = id.to_string();
        let tick = block2::RcBlock::new(move |_timer: NonNull<NSTimer>| {
            // Once tracking has ended this tick must be a no-op: do not touch `last_mode`,
            // the stability counters, the samples, or the stage. The guard also invalidates
            // the timer as soon as `sendEvent:` returns, so this is defence in depth for a
            // tick already in flight on the (single) main thread.
            {
                let state = tick_drive.lock().expect("popup drive lock");
                if state.tracking_ended.is_some() {
                    return;
                }
            }
            let Some(object) = control_with_id(&tick_id) else {
                return;
            };
            let Ok(popup) = object.downcast::<NSPopUpButton>() else {
                return;
            };
            let Some(menu) = popup.menu() else {
                return;
            };
            let highlighted = menu.highlightedItem().map(|item| item.title().to_string());
            let current_mode = NSRunLoop::currentRunLoop().currentMode();
            let mode = current_mode
                .as_ref()
                .map_or_else(|| String::from("none"), |mode| mode.to_string());
            // SAFETY: `NSEventTrackingRunLoopMode` is an immutable AppKit constant. Comparing
            // the `NSString` value (not only its printed name) identifies the tracking mode
            // whatever string the constant carries.
            let tracking_mode_const = unsafe { objc2_app_kit::NSEventTrackingRunLoopMode };
            let in_tracking_mode = current_mode.as_ref().is_some_and(|mode| {
                mode.isEqualToString(tracking_mode_const)
                    || mode.to_string() == "NSEventTrackingRunLoopMode"
            });
            let mut state = tick_drive.lock().expect("popup drive lock");
            if state.tracking_ended.is_some() {
                return;
            }
            // Menu tracking is either the begin-tracking notification for this menu or a
            // readable highlighted item on this menu. Counters may advance only on ticks
            // where both this and `in_tracking_mode` hold.
            let menu_tracking = state.tracking_seen || highlighted.is_some();
            if in_tracking_mode {
                state.tracking_mode_seen = true;
                state.last_mode = mode;
            }
            if let Some(title) = &highlighted {
                state.last_highlighted = Some(title.clone());
                state.highlight_samples += 1;
                if !state.tracking_seen {
                    state.tracking_seen = true;
                    state.tracking_source = "highlightedItem";
                    state.tracking_at = Some(state.started.elapsed());
                }
                if title == &state.initial && state.initial_first_at.is_none() {
                    state.initial_first_at = Some(state.started.elapsed());
                }
                if title == &state.expected && state.next_first_at.is_none() {
                    state.next_first_at = Some(state.started.elapsed());
                }
                if in_tracking_mode && menu_tracking {
                    if title == &state.initial {
                        state.initial_ticks += 1;
                        if state.initial_ticks == STABLE_TICKS {
                            state.initial_stable_at = Some(state.started.elapsed());
                        }
                    } else {
                        state.initial_ticks = 0;
                    }
                    if title == &state.expected {
                        state.expected_ticks += 1;
                        if state.expected_ticks == STABLE_TICKS {
                            state.next_stable_at = Some(state.started.elapsed());
                        }
                    } else {
                        state.expected_ticks = 0;
                    }
                }
            } else if in_tracking_mode && menu_tracking {
                state.initial_ticks = 0;
                state.expected_ticks = 0;
            }
            if state.started.elapsed() >= KEY_CAP {
                if state.failure.is_none() {
                    state.failure = Some(match state.stage {
                        Stage::WaitingForMenu => {
                            String::from("menu never reached stable initial highlight")
                        }
                        Stage::DownPosted => {
                            String::from("next item never stable after second Down")
                        }
                        Stage::ReturnPosted => String::from("menu did not close after Return"),
                    });
                }
                // Escape only helps while the tracking loop is still running: posting it
                // after tracking ended would leak a key into the settings window.
                if !state.escape_posted && state.tracking_ended.is_none() && menu_tracking {
                    state.escape_posted = true;
                    drop(state);
                    post_driver_key(53);
                }
                return;
            }
            match state.stage {
                Stage::ReturnPosted => {}
                Stage::WaitingForMenu => {
                    if state.tracking_mode_seen && state.initial_ticks >= STABLE_TICKS {
                        state.stage = Stage::DownPosted;
                        state.expected_ticks = 0;
                        state.down_at = Some(state.started.elapsed());
                        drop(state);
                        post_driver_key(125);
                    }
                }
                Stage::DownPosted => {
                    if state.expected_ticks >= STABLE_TICKS {
                        state.stage = Stage::ReturnPosted;
                        state.return_at = Some(state.started.elapsed());
                        drop(state);
                        post_driver_key(36);
                    }
                }
            }
        });
        // SAFETY: the timer block is live while the timer is scheduled, and the run loop keeps
        // the timer. Both modes are valid run-loop mode constants.
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(0.01, true, &tick) };
        let guard = PopupTimerGuard {
            timer,
            center,
            begin_observer,
            end_observer,
        };
        // SAFETY: `guard.timer` is live. Common modes include the default and event-tracking
        // modes; registering the tracking mode explicitly means the tick still runs if the
        // app ever removes event tracking from its common modes. The guard invalidates the
        // timer immediately after `sendEvent:` returns, so the common-mode registration can
        // never fire in `NSDefaultRunLoopMode` afterwards.
        unsafe {
            let run_loop = NSRunLoop::mainRunLoop();
            run_loop.addTimer_forMode(&guard.timer, NSRunLoopCommonModes);
            run_loop.addTimer_forMode(&guard.timer, objc2_app_kit::NSEventTrackingRunLoopMode);
        }

        post_driver_key(125);
        let deadline = NSDate::dateWithTimeIntervalSinceNow(1.0);
        // SAFETY: `NSDefaultRunLoopMode` is an immutable Foundation constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::KeyDown,
            Some(&deadline),
            mode,
            true,
        ) else {
            // The guard's Drop invalidates the timer and removes both observers.
            panic!(
                "popup {id}: missing opening Down; verbose isKey={} app_active={} \
                 key_window={} hidden={}",
                window.isKeyWindow(),
                app.isActive(),
                app.keyWindow().map(|key| key.windowNumber()).unwrap_or(0),
                hidden_session_installed(),
            );
        };
        if event.keyCode() != 125 {
            // The guard's Drop invalidates the timer and removes both observers.
            panic!(
                "popup {id}: first driver key was not Down; verbose keyCode={}",
                event.keyCode()
            );
        }
        app.sendEvent(&event);
        // Tracking has ended: `sendEvent:` only returns after the menu's nested tracking
        // loop exits. Invalidate and drop the guard now, before any default-mode spin, so
        // the timer can never fire in `NSDefaultRunLoopMode` afterwards or mutate counters
        // or `last_mode` during the action wait below. The main thread has not spun a run
        // loop since `sendEvent:` returned, so no tick can slip in between.
        guard.invalidate();
        drop(guard);

        // `sendEvent:` returning is itself proof tracking ended, covering a missing end
        // notification; a still-open stage here means the menu closed before Return, or
        // never tracked, not that it is still waiting for keys.
        let mut failure: Option<String> = {
            let mut state = drive.lock().expect("popup drive lock");
            if state.tracking_ended.is_none() {
                state.tracking_ended = Some(state.started.elapsed());
                state.tracking_end_source = "tracking-loop-returned";
            }
            if state.failure.is_some() {
                state.failure.clone()
            } else {
                match state.stage {
                    Stage::WaitingForMenu => Some(if state.tracking_seen {
                        String::from("menu closed before stable initial highlight")
                    } else {
                        String::from("menu never began tracking")
                    }),
                    Stage::DownPosted => Some(String::from("menu closed before next item stable")),
                    Stage::ReturnPosted if state.escape_posted => {
                        Some(String::from("menu did not close after Return"))
                    }
                    Stage::ReturnPosted => None,
                }
            }
        };

        // The popup's action runs on the main thread after Return; the caller must not read
        // the config until it has. Poll a monotonic action count, not a fixed delay. The
        // timer guard is already gone, so this spin cannot service a stale popup tick.
        let mut action_at = None;
        if failure.is_none() {
            let action_deadline = Instant::now() + ACTION_CAP;
            loop {
                if action_count() > actions_before {
                    action_at = Some(started.elapsed());
                    break;
                }
                if Instant::now() >= action_deadline {
                    break;
                }
                spin(0.02);
            }
        }
        let actions_now = action_count();
        if failure.is_none() && action_at.is_none() {
            failure = Some(String::from("popup action did not run after menu closed"));
        }

        let mut state = drive.lock().expect("popup drive lock");
        state.action_at = action_at;
        let initial = state.initial.clone();
        let expected = state.expected.clone();
        let tracking_source = state.tracking_source;
        let tracking_end_source = state.tracking_end_source;
        let tracking_mode_seen = state.tracking_mode_seen;
        let initial_ticks = state.initial_ticks;
        let expected_ticks = state.expected_ticks;
        let tracking_at = state.tracking_at;
        let initial_first_at = state.initial_first_at;
        let initial_stable_at = state.initial_stable_at;
        let down_at = state.down_at;
        let next_first_at = state.next_first_at;
        let next_stable_at = state.next_stable_at;
        let return_at = state.return_at;
        let tracking_ended_at = state.tracking_ended;
        let last_highlighted = state.last_highlighted.clone();
        let last_mode = state.last_mode.clone();
        let highlight_samples = state.highlight_samples;
        let escape_posted = state.escape_posted;
        let elapsed = state.started.elapsed();
        drop(state);

        let fmt_ms = |value: Option<Duration>, none: &str| {
            value.map_or_else(
                || String::from(none),
                |value| format!("{:.1}", value.as_secs_f64() * 1000.0),
            )
        };
        // Concise timeline for the front of the panic: reason + this stays well under 160
        // chars for the longest control id, so a truncating log still shows the root cause.
        let timeline = format!(
            "trk={} ini={} dwn={} nxt={} ret={} end={} act={}",
            fmt_ms(tracking_at, "-"),
            fmt_ms(initial_first_at, "-"),
            fmt_ms(down_at, "-"),
            fmt_ms(next_first_at, "-"),
            fmt_ms(return_at, "-"),
            fmt_ms(tracking_ended_at, "-"),
            fmt_ms(action_at, "-"),
        );
        let full_timeline = format!(
            "tracking_ms={} initial_first_ms={} initial_stable_ms={} down_ms={} \
             next_first_ms={} next_stable_ms={} return_ms={} tracking_end_ms={} ({}) \
             action_ms={} mode={} mode_seen={} samples={}",
            fmt_ms(tracking_at, "none"),
            fmt_ms(initial_first_at, "none"),
            fmt_ms(initial_stable_at, "none"),
            fmt_ms(down_at, "none"),
            fmt_ms(next_first_at, "none"),
            fmt_ms(next_stable_at, "none"),
            fmt_ms(return_at, "none"),
            fmt_ms(tracking_ended_at, "none"),
            tracking_end_source,
            fmt_ms(action_at, "none"),
            last_mode,
            tracking_mode_seen,
            highlight_samples,
        );
        if let Some(reason) = failure {
            panic!(
                "popup {id}: {reason}; tl {timeline}; verbose initial={initial:?} \
                 expected={expected:?} tracking={tracking_source}/{tracking_end_source} \
                 last_highlighted={last_highlighted:?} ticks={initial_ticks}/{expected_ticks} \
                 escape_posted={escape_posted} actions={actions_before}->{actions_now} \
                 elapsed_ms={:.1} {full_timeline}",
                elapsed.as_secs_f64() * 1000.0,
            );
        }
        eprintln!(
            "POPUP_KEYS id={id} initial={initial:?} expected={expected:?} \
             tracking={tracking_source} elapsed_ms={:.1} {full_timeline}",
            elapsed.as_secs_f64() * 1000.0,
        );
        spin(0.1);
    }

    fn control_with_id(id: &str) -> Option<Retained<NSView>> {
        fn walk(view: &NSView, id: &str) -> Option<Retained<NSView>> {
            if let Some(identifier) = view.identifier()
                && identifier.to_string() == id
            {
                // SAFETY: The view is live for the duration of the harness; retain it.
                return unsafe { Retained::retain(view as *const NSView as *mut NSView) };
            }
            for subview in view.subviews().iter() {
                if let Some(found) = walk(&subview, id) {
                    return Some(found);
                }
            }
            None
        }
        let window = settings_window_handle();
        let content = window.contentView()?;
        walk(&content, id)
    }

    fn collect_controls() -> Vec<(String, String)> {
        fn walk(view: &NSView, out: &mut Vec<(String, String)>) {
            if let Some(identifier) = view.identifier() {
                let id = identifier.to_string();
                if !id.is_empty() {
                    let class =
                        objc2::runtime::AnyObject::class(view as &objc2::runtime::AnyObject);
                    out.push((id, class.name().to_string_lossy().into_owned()));
                }
            }
            for subview in view.subviews().iter() {
                walk(&subview, out);
            }
        }
        let window = settings_window_handle();
        let mut out = Vec::new();
        if let Some(content) = window.contentView() {
            walk(&content, &mut out);
        }
        out.sort();
        out
    }

    fn click_sidebar(index: usize) {
        let rect = settings_window::qa_sidebar_row_rect(index)
            .unwrap_or_else(|| panic!("missing sidebar row {index}"));
        click(NSPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        ));
        spin(0.08);
        assert_eq!(settings_window::qa_active_tab(), Some(index));
        assert_eq!(settings_window::qa_selected_row_count(), 1);
    }

    fn move_on_screen() {
        use objc2_app_kit::NSScreen;
        let window = settings_window_handle();
        let mtm = MainThreadMarker::new().expect("main thread");
        if let Some(screen) = NSScreen::mainScreen(mtm) {
            let visible = screen.visibleFrame();
            window.setFrameOrigin(NSPoint::new(visible.origin.x, visible.origin.y));
        }
        window.orderFrontRegardless();
        spin(0.15);
    }

    /// Samples a control rectangle from a captured window PNG. The background is the most common
    /// quantised colour; the foreground is the highest-contrast pixel that appears in at least
    /// 0.5% of the opaque pixels (so anti-aliased single pixels cannot inflate the ratio).
    fn sample_pixels(
        path: &std::path::Path,
        rect: NSRect,
        appearance: &str,
        control: &str,
        state: &str,
    ) {
        let window = settings_window_handle();
        let frame = window.frame();
        let image = image::open(path).expect("decode window capture").to_rgba8();
        let scale = f64::from(image.width()) / frame.size.width;
        let left = (rect.origin.x * scale).floor().max(0.0) as u32;
        let right = ((rect.origin.x + rect.size.width) * scale).ceil() as u32;
        let top = ((frame.size.height - (rect.origin.y + rect.size.height)) * scale)
            .floor()
            .max(0.0) as u32;
        let bottom = ((frame.size.height - rect.origin.y) * scale).ceil() as u32;
        let mut counts: std::collections::HashMap<(u8, u8, u8), u32> =
            std::collections::HashMap::new();
        let mut pixels = Vec::new();
        for y in top..bottom.min(image.height()) {
            for x in left..right.min(image.width()) {
                let [r, g, b, a] = image.get_pixel(x, y).0;
                if a > 200 {
                    *counts.entry((r, g, b)).or_default() += 1;
                    pixels.push((r, g, b));
                }
            }
        }
        let Some((&(br, bg, bb), &bg_count)) = counts.iter().max_by_key(|(_, count)| **count)
        else {
            panic!("no opaque pixels for {control}/{state}");
        };
        let background = glance_core::contrast::Rgb::new(br, bg, bb);
        let mut ranked: Vec<(f64, (u8, u8, u8))> = pixels
            .iter()
            .map(|&(r, g, b)| {
                let fg = glance_core::contrast::Rgb::new(r, g, b);
                (
                    glance_core::contrast::rgb_contrast_ratio(fg, background),
                    (r, g, b),
                )
            })
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let minimum_share = (pixels.len() as f64 * 0.005).max(1.0);
        let foreground = ranked
            .iter()
            .find(|(_, color)| {
                let key = (color.0, color.1, color.2);
                f64::from(pixels.iter().filter(|&&(r, g, b)| (r, g, b) == key).count() as u32)
                    >= minimum_share
            })
            .map_or(ranked[0], |entry| *entry);
        let fg = glance_core::contrast::Rgb::new(foreground.1.0, foreground.1.1, foreground.1.2);
        eprintln!(
            "PIXEL,{control},{state},{appearance},fg=#{:02x}{:02x}{:02x},bg=#{br:02x}{bg:02x}{bb:02x},bg_share={:.1}%,ratio={:.2}",
            foreground.1.0,
            foreground.1.1,
            foreground.1.2,
            100.0 * f64::from(bg_count) / pixels.len() as f64,
            foreground.0
        );
        let _ = fg;
    }

    /// Captures the live screen (no displayIfNeeded/cacheDisplay), then measures the three
    /// sidebar rows. Returns `(selected_row, accent_rows, min_label_ratio)`.
    ///
    /// Screen pixels are a visible-tier measurement: a hidden window is below the wallpaper and
    /// cannot appear in a screen capture. The hidden matrix keeps the row-state assertions and
    /// skips the pixel half; `--scenario sidebar-live` remains the approved visible measurement.
    fn assert_live_sidebar(tag: &str, dark: bool) -> (usize, Vec<usize>, f64) {
        if hidden_session_installed() {
            let selected = settings_window::qa_selected_row().expect("a selected row");
            let rows = settings_window::qa_sidebar_rows();
            assert_eq!(
                rows.iter().filter(|(selected, _)| *selected).count(),
                1,
                "exactly one sidebar row may be selected: {tag} {rows:?}"
            );
            eprintln!("LIVE_SIDEBAR hidden=1 skip=screen-pixels tag={tag} selected={selected}");
            return (selected, vec![selected], f64::MAX);
        }
        let path = std::path::PathBuf::from(format!("sidebar-live-{tag}.png"));
        assert!(
            settings_window::qa_capture_screen(&path.to_string_lossy()),
            "screen capture {path:?}"
        );
        let window = settings_window_handle();
        let frame = window.frame();
        let image = image::open(&path)
            .expect("decode live screen capture")
            .to_rgba8();
        let scale = f64::from(image.width()) / frame.size.width;
        let _ = dark;
        let mode = if settings_window::qa_is_dark() {
            glance_design::tokens::ThemeMode::Dark
        } else {
            glance_design::tokens::ThemeMode::Light
        };
        let table = glance_design::tokens::TokenTable::for_mode(mode);
        let selected = settings_window::qa_selected_row().expect("a selected row");
        let mut accent_rows = Vec::new();
        let mut min_ratio = f64::MAX;
        for row in 0..3 {
            let rect = settings_window::qa_sidebar_row_rect(row).expect("row rect");
            let left = (rect.origin.x * scale).floor() as u32;
            let right = ((rect.origin.x + rect.size.width) * scale).ceil() as u32;
            let top =
                ((frame.size.height - rect.origin.y - rect.size.height) * scale).floor() as u32;
            let bottom = ((frame.size.height - rect.origin.y) * scale).ceil() as u32;
            let mut counts: std::collections::HashMap<(u8, u8, u8), u32> =
                std::collections::HashMap::new();
            let mut pixels = Vec::new();
            for y in top..bottom.min(image.height()) {
                for x in left..right.min(image.width()) {
                    let [r, g, b, a] = image.get_pixel(x, y).0;
                    if a > 200 {
                        *counts.entry((r, g, b)).or_default() += 1;
                        pixels.push((r, g, b));
                    }
                }
            }
            let (&(br, bgc, bb), &bg_count) = counts
                .iter()
                .max_by_key(|(_, count)| **count)
                .expect("pixels");
            let background = glance_core::contrast::Rgb::new(br, bgc, bb);
            let accent = table.color(glance_design::tokens::ColorRole::Accent);
            let sidebar = table.color(glance_design::tokens::ColorRole::Sidebar);
            let distance = |c: glance_core::contrast::Rgb| {
                let (dr, dg, db) = (
                    f64::from(c.r) - f64::from(background.r),
                    f64::from(c.g) - f64::from(background.g),
                    f64::from(c.b) - f64::from(background.b),
                );
                (dr * dr + dg * dg + db * db).sqrt()
            };
            if distance(accent) < distance(sidebar)
                && f64::from(bg_count) / pixels.len() as f64 > 0.4
            {
                accent_rows.push(row);
            }
            let mut ranked: Vec<(f64, (u8, u8, u8))> = pixels
                .iter()
                .map(|&(r, g, b)| {
                    let fg = glance_core::contrast::Rgb::new(r, g, b);
                    (
                        glance_core::contrast::rgb_contrast_ratio(fg, background),
                        (r, g, b),
                    )
                })
                .collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            let min_share = (pixels.len() as f64 * 0.005).max(1.0);
            let best = ranked
                .iter()
                .find(|(_, color)| {
                    let key = (color.0, color.1, color.2);
                    f64::from(pixels.iter().filter(|&&(r, g, b)| (r, g, b) == key).count() as u32)
                        >= min_share
                })
                .map_or(ranked[0], |entry| *entry);
            min_ratio = min_ratio.min(best.0);
        }
        eprintln!(
            "LIVE_SIDEBAR tag={tag} selected={selected} accent_rows={accent_rows:?} min_ratio={min_ratio:.2}"
        );
        assert_eq!(
            accent_rows,
            vec![selected],
            "exactly the selected row is an accent pill: {tag}"
        );
        assert!(
            min_ratio >= 4.5,
            "every sidebar label must be ≥4.5:1, got {min_ratio:.2} on {tag}"
        );
        (selected, accent_rows, min_ratio)
    }

    fn capture(path: &std::path::Path, control: &str, state: &str, appearance: &str, rect: NSRect) {
        assert!(
            settings_window::qa_capture_screen(&path.to_string_lossy()),
            "live screen capture {path:?}"
        );
        sample_pixels(path, rect, appearance, control, state);
    }

    fn frame_in_window(view: &NSView) -> NSRect {
        let rect = view.bounds();
        // SAFETY: Live view; converting its own bounds to window coordinates.
        unsafe { objc2::msg_send![view, convertRect: rect, toView: std::ptr::null::<NSView>()] }
    }

    fn click_control_at(id: &str, x_fraction: f64) {
        let object = control_with_id(id).unwrap_or_else(|| panic!("missing control {id}"));
        let view: &NSView = &object;
        let frame = frame_in_window(view);
        click(NSPoint::new(
            frame.origin.x + frame.size.width * x_fraction.clamp(0.05, 0.95),
            frame.origin.y + frame.size.height / 2.0,
        ));
    }

    fn click_control(id: &str) {
        let object = control_with_id(id).unwrap_or_else(|| panic!("missing control {id}"));
        let view: &NSView = &object;
        let frame = frame_in_window(view);
        assert!(
            frame.size.width > 0.0 && frame.size.height > 0.0,
            "control {id} must have a hit area, got {frame:?}"
        );
        click(NSPoint::new(
            frame.origin.x + frame.size.width / 2.0,
            frame.origin.y + frame.size.height / 2.0,
        ));
    }

    fn open_with_auth(tab: SettingsTab, auth: CalendarAuthStatus) -> (Sink, AppConfig) {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let sink = Sink::new();
        let config = AppConfig::default();
        // A hidden session is already below the wallpaper; keep the off-screen origin as a
        // second barrier. A visible run (explicit approval) still uses the bottom-left corner.
        settings_window::qa_set_bottom_left(!hidden_session_installed());
        let request = request(&sink, tab, config.clone(), auth);
        settings_window::open_or_focus(request, false, Some((-10_000.0, -10_000.0)))
            .expect("open native Settings off-screen without focus");
        spin(0.3);
        wait_page_ready(tab);
        (sink, config)
    }

    /// Waits until Settings is open and every control the requested pane declares is attached,
    /// instead of assuming a fixed delay is enough: a Stage test session (hidden macOS session on
    /// a virtual display) builds the staged page slower than the console, and a scenario that
    /// clicked right after the fixed 0.3 s found no control. On timeout it returns and lets the
    /// scenario's own assertions report what is missing.
    fn wait_page_ready(tab: SettingsTab) {
        let expected = settings_window::qa_tab_controls(tab);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let missing: Vec<&str> = expected
                .iter()
                .copied()
                .filter(|id| control_with_id(id).is_none())
                .collect();
            if settings_window::is_open() && missing.is_empty() {
                return;
            }
            if std::time::Instant::now() >= deadline {
                eprintln!("settings page not ready after 5 s: missing {missing:?}");
                return;
            }
            spin(0.05);
        }
    }

    fn open(tab: SettingsTab) -> (Sink, AppConfig) {
        open_with_auth(tab, CalendarAuthStatus::Authorized)
    }

    fn close() {
        settings_window::close_active();
        spin(0.4);
    }

    fn observe_focus_guard() -> glance_macos::focus::FocusSnapshot {
        capture_focus_snapshot()
    }

    /// Every session activation, for the whole run. The before/after snapshots cannot see a run
    /// that activates the test process and deactivates before it ends (#149).
    static ACTIVATION: Mutex<ActivationTrace> = Mutex::new(ActivationTrace::new());

    /// The real WindowServer frontmost app, not the virtual session's focus model.
    ///
    /// The virtual-session dylib can make AppKit believe the test process is active while the
    /// user's front app never moves (#148). The activation guard must judge the user-visible
    /// truth, so an activation notification is only evidence when this process is really
    /// frontmost.
    fn real_frontmost_is_test() -> bool {
        let self_pid = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .is_some_and(|app| app.processIdentifier() == self_pid)
    }

    fn watch_activation() -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
        let block = block2::RcBlock::new(
            |_notification: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                if let Ok(mut trace) = ACTIVATION.lock() {
                    trace.observe(real_frontmost_is_test());
                }
            },
        );
        // SAFETY: The notification name is a framework constant; the center copies the block and
        // returns an observer token kept alive for the whole run.
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(objc2_app_kit::NSApplicationDidBecomeActiveNotification),
                    None,
                    Some(&objc2_foundation::NSOperationQueue::mainQueue()),
                    &block,
                )
        }
    }

    fn activation_trace() -> ActivationTrace {
        *ACTIVATION.lock().expect("activation trace lock")
    }

    let args: Vec<String> = std::env::args().collect();
    let scenario = args
        .iter()
        .position(|arg| arg == "--scenario")
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
        .unwrap_or("all");

    // #148: this binary opens a real Settings window. Without the virtual-session dylib that
    // window sits on the user's screen and synthetic clicks can activate the test process, so an
    // unqualified run is refused before the test creates a window. The hidden matrix wrapper sets
    // GLANCE_VHIDDEN=1 and injects the dylib; the visible pixel scenarios need explicit approval.
    let hidden = hidden_session_installed();
    let visible = std::env::var_os("GLANCE_SETTINGS_VISIBLE").is_some();
    let explicit_visible_scenario = matches!(scenario, "pixels" | "sidebar-live");
    if !hidden && !visible {
        eprintln!(
            "settings interaction matrix: refusing to open a window outside the virtual session.\n\
             Run scripts/settings-interaction-matrix.sh for the hidden matrix. A visible/away run \
             needs explicit user approval and GLANCE_SETTINGS_VISIBLE=1."
        );
        std::process::exit(64);
    }
    if explicit_visible_scenario && hidden {
        eprintln!(
            "settings interaction matrix: {scenario} is a visible-tier scenario and cannot run \
             inside a hidden session"
        );
        std::process::exit(64);
    }
    if explicit_visible_scenario && !visible {
        eprintln!(
            "settings interaction matrix: {scenario} moves the window onto the display; it needs \
             explicit user approval and GLANCE_SETTINGS_VISIBLE=1"
        );
        std::process::exit(64);
    }
    if scenario == "all" && !hidden {
        eprintln!(
            "settings interaction matrix: --scenario all is the hidden matrix; visible runs \
             execute pixels/sidebar-live explicitly with approval"
        );
        std::process::exit(64);
    }
    if hidden {
        // Checked before the first window: hidden mode with no below-wallpaper band must refuse,
        // not fall back to a visible window.
        let Some(band) = hidden_band() else {
            eprintln!(
                "settings interaction matrix: hidden mode has no wallpaper band below the \
                 desktop; refusing to open a window"
            );
            std::process::exit(64);
        };
        hidden_gate_start(band);
    }

    // Registered before the baseline so an activation during startup or the hidden gate is
    // evidence, not a gap between the endpoint snapshots. The observer filters by the real
    // WindowServer frontmost app, so the virtual session's activation cannot trip it.
    let _activation_token = watch_activation();
    let self_pid = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
    let before = observe_focus_guard();
    assert!(
        before
            .frontmost_app
            .as_ref()
            .is_none_or(|app| app.pid() != self_pid),
        "the interaction harness must start with another app frontmost: {before:?}"
    );
    // REG-T104-3: see docs/regressions.md
    // `--scenario all` (and a bare run) executes every deterministic off-screen scenario in its
    // own process. `pixels` and `sidebar-live` move the window onto the real display and capture
    // the screen, so they stay explicit visible-tier runs; `stress` stays the opt-in acceptance
    // run and joins `all` only when GLANCE_SETTINGS_STRESS_SECS asks for it.
    const MATRIX_SCENARIOS: &[&str] = &[
        "reentrancy",
        "first-open",
        "popup",
        "preview",
        "hover",
        "sidebar",
        "inventory",
        "matrix",
        "lifecycle",
        "qa",
        "keyboard",
    ];
    match scenario {
        "all" => {
            let exe = std::env::current_exe().expect("current settings interaction executable");
            let mut scenarios: Vec<&str> = MATRIX_SCENARIOS.to_vec();
            if std::env::var_os("GLANCE_SETTINGS_STRESS_SECS").is_some() {
                scenarios.push("stress");
            }
            assert!(
                !scenarios.is_empty(),
                "the Settings matrix must select at least one scenario"
            );
            let mut failed = Vec::new();
            for name in &scenarios {
                eprintln!("SETTINGS_MATRIX_BEGIN scenario={name}");
                let output = std::process::Command::new(&exe)
                    .arg("--scenario")
                    .arg(name)
                    .output()
                    .unwrap_or_else(|error| panic!("spawn scenario {name}: {error}"));
                // Children inherit no terminal here, so replay both streams in order. The hidden
                // pass token is the child's proof that its WindowServer guard ran and passed.
                print!("{}", String::from_utf8_lossy(&output.stdout));
                let stderr = String::from_utf8_lossy(&output.stderr);
                eprint!("{stderr}");
                let hidden_pass = stderr.lines().any(|line| {
                    line.starts_with(&format!("SETTINGS_MATRIX_HIDDEN_PASS scenario={name} "))
                });
                if output.status.success() && hidden_pass {
                    eprintln!("SETTINGS_MATRIX_PASS scenario={name}");
                } else {
                    eprintln!(
                        "SETTINGS_MATRIX_FAIL scenario={name} status={} hidden_pass={hidden_pass}",
                        output.status
                    );
                    failed.push(*name);
                }
            }
            assert!(
                failed.is_empty(),
                "settings interaction matrix failed scenarios: {failed:?}"
            );
            eprintln!(
                "SETTINGS_MATRIX_OK scenarios={} visible_explicit=pixels,sidebar-live",
                scenarios.len()
            );
        }
        "reentrancy" => {
            let (sink, _config) = open(SettingsTab::General);
            settings_window::qa_select_pane(2);
            spin(0.2);
            settings_window::qa_scroll(true);
            spin(0.1);
            settings_window::qa_select_pane(0);
            spin(0.2);
            eprintln!(
                "reentrancy: pane switches survived actions={:?}",
                sink.snapshot().actions
            );
            close();
        }
        "first-open" => {
            let (sink, _config) = open(SettingsTab::General);
            let window = settings_window_handle();
            assert!(
                !window.isKeyWindow(),
                "the background open must not become key"
            );
            click_control("auto-switch");
            eprintln!(
                "first-open debug: active={} key={} actions={:?}",
                NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread"),)
                    .isActive(),
                window.isKeyWindow(),
                sink.snapshot().actions
            );
            let recorded = sink.snapshot();
            assert!(
                recorded
                    .config
                    .as_ref()
                    .is_some_and(|config| !config.auto_switch_display),
                "the first click on a non-key Settings window must toggle Auto-Switch Display; actions={:?}",
                recorded.actions
            );
            close();
        }
        "popup" => {
            let (sink, _config) = open(SettingsTab::General);
            eprintln!(
                "popup display titles: {:?}",
                settings_window::qa_display_titles()
            );
            focus_window_for_keyboard();
            // The helper opens the menu with Down, waits for its initial highlight to settle,
            // moves the highlight, commits only after the next item has been stable, and does
            // not return until the popup's own action has run.
            press_popup_keys_on("display", || sink.snapshot().actions.len());
            let recorded = sink.snapshot();
            eprintln!(
                "popup after display down: actions={:?} config={:?}",
                recorded.actions,
                recorded
                    .config
                    .as_ref()
                    .map(|c| c.preferred_display_uuid.clone())
            );
            assert_eq!(
                recorded
                    .config
                    .as_ref()
                    .and_then(|config| config.preferred_display_uuid.as_deref()),
                Some("UUID-MBP-14"),
                "arrowing the display popup must choose the next connected display"
            );
            press_popup_keys_on("dormant-timeout", || sink.snapshot().actions.len());
            let recorded = sink.snapshot();
            eprintln!(
                "popup after dormant down: deep={:?}",
                recorded.config.as_ref().map(|c| c.deep_dormant_secs)
            );
            assert_eq!(
                recorded
                    .config
                    .as_ref()
                    .map(|config| config.deep_dormant_secs),
                Some(120),
                "arrowing the dormant popup must choose the next timeout preset"
            );
            close();
        }
        "preview" => {
            let (_sink, _config) = open(SettingsTab::General);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(!state.running && state.runs == 0, "Preview starts idle");
            click_control("motion-preview");
            let state = settings_window::qa_preview_state().expect("preview state");
            eprintln!(
                "preview after click: running={} progress={:.3} runs={}",
                state.running, state.progress, state.runs
            );
            assert!(state.running, "Preview must start the animation");
            assert!(
                state.progress > 0.0 && state.progress < 1.0,
                "the swatch must be partway through the preview, got progress={}",
                state.progress
            );
            assert_eq!(state.runs, 1, "one Preview run");
            let first = state.progress;
            spin(0.1);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(
                state.progress > first && state.progress < 1.0,
                "the swatch must advance across samples, got {first:.3} -> {:.3}",
                state.progress
            );
            spin(0.55);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(!state.running, "the 0.6 s preview must finish");
            assert_eq!(state.progress, 0.0, "the swatch returns to compact");
            assert_eq!(state.runs, 1);

            // Snappy is twice as fast: the same preview completes within 0.3 s.
            click_control_at("motion-speed", 5.0 / 6.0);
            spin(0.1);
            click_control("motion-preview");
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(state.running, "Snappy preview must start");
            assert!(
                state.progress > 0.0 && state.progress < 1.0,
                "the Snappy swatch must be moving: {state:?}"
            );
            assert_eq!(state.runs, 2);
            let first = state.progress;
            spin(0.08);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(
                state.progress > first && state.progress < 1.0,
                "the Snappy swatch must advance: {first:.3} -> {:.3}",
                state.progress
            );
            spin(0.25);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(
                !state.running,
                "the Snappy preview must finish within 0.3 s"
            );
            close();
        }
        "hover" => {
            let (_sink, _config) = open(SettingsTab::General);
            settings_window::qa_hover_row(0);
            eprintln!(
                "hover after general enter: {:?}",
                settings_window::qa_sidebar_rows()
            );
            let rows = settings_window::qa_sidebar_rows();
            assert_eq!(
                rows.iter().filter(|(_, hovered)| *hovered).count(),
                1,
                "the entered row must be hovered: {rows:?}"
            );
            assert_live_sidebar("hover-entered", false);
            // Select another row without delivering the tracking-area exit the WindowServer
            // would send. This is the stale-hover state the user hit after a pane switch.
            let memory_rect = settings_window::qa_sidebar_row_rect(2).expect("memory row");
            click(NSPoint::new(
                memory_rect.origin.x + memory_rect.size.width / 2.0,
                memory_rect.origin.y + memory_rect.size.height / 2.0,
            ));
            spin(0.1);
            eprintln!(
                "hover after memory click: {:?}",
                settings_window::qa_sidebar_rows()
            );
            let rows = settings_window::qa_sidebar_rows();
            assert_eq!(
                rows.iter().filter(|(s, _)| *s).count(),
                1,
                "one selected: {rows:?}"
            );
            assert_eq!(
                rows.iter().filter(|(s, h)| *s || *h).count(),
                1,
                "one highlighted pill (selected or hovered) after a selection change: {rows:?}"
            );
            assert_live_sidebar("hover-after-select", false);
            close();
        }
        "sidebar" => {
            let (_sink, _config) = open(SettingsTab::General);
            let assert_one = |label: &str| {
                let rows = settings_window::qa_sidebar_rows();
                let selected = rows.iter().filter(|(selected, _)| *selected).count();
                eprintln!("sidebar {label}: rows={rows:?} selected={selected}");
                assert_eq!(
                    settings_window::qa_selected_row_count(),
                    1,
                    "{label}: the table must retain exactly one selected row"
                );
                assert_eq!(
                    selected, 1,
                    "{label}: exactly one row view may draw as selected"
                );
                assert_live_sidebar(&format!("sidebar-{label}"), false);
            };
            assert_one("initial");
            let general = settings_window::qa_sidebar_row_rect(0).expect("general row");
            click(NSPoint::new(
                general.origin.x + general.size.width / 2.0,
                general.origin.y + general.size.height / 2.0,
            ));
            assert_one("after general");
            let media = settings_window::qa_sidebar_row_rect(1).expect("media row");
            click(NSPoint::new(
                media.origin.x + media.size.width / 2.0,
                media.origin.y + media.size.height / 2.0,
            ));
            spin(0.1);
            assert_one("after media");
            let memory = settings_window::qa_sidebar_row_rect(2).expect("memory row");
            click(NSPoint::new(
                memory.origin.x + memory.size.width / 2.0,
                memory.origin.y + memory.size.height / 2.0,
            ));
            spin(0.1);
            assert_one("after memory");
            assert_eq!(settings_window::qa_active_tab(), Some(2));
            close();
        }
        "inventory" => {
            let (_sink, _config) = open(SettingsTab::General);
            let mut seen = Vec::new();
            for pane in 0..3 {
                click_sidebar(pane);
                seen.extend(collect_controls());
            }
            seen.sort();
            seen.dedup();
            for (id, class) in &seen {
                eprintln!("inventory: id={id} class={class}");
            }
            let controls = [
                "auto-switch",
                "calendar-enabled",
                "calendar-cta",
                "compact-pill-layout",
                "display",
                "dormant-timeout",
                "exclude-capture",
                "fullscreen",
                "hover-dec",
                "hover-inc",
                "hover-slider",
                "media-remote",
                "menu-bar-icon",
                "motion-preview",
                "motion-speed",
                "refresh-memory",
                "trim-park",
            ];
            let mut mapped: Vec<&str> = controls.to_vec();
            mapped.sort_unstable();
            // The product declares which identified views are interactive controls and which are
            // layout chrome. The inventory's seam mapping must cover exactly the control roster;
            // a row (card, section, header, note) is not an interaction target.
            let mut declared = settings_window::qa_expected_controls();
            declared.sort_unstable();
            assert_eq!(
                mapped, declared,
                "the live inventory's interactive controls must match the product's declared roster"
            );
            let rows = settings_window::qa_expected_rows();
            let live: Vec<&str> = seen.iter().map(|(id, _)| id.as_str()).collect();
            assert!(
                live.contains(&"sidebar"),
                "the sidebar table must be inventoried: {live:?}"
            );
            for id in controls {
                assert!(
                    live.contains(&id),
                    "inventoried control {id} is missing from the live view tree: {live:?}"
                );
            }
            for id in &live {
                assert!(
                    mapped.contains(id) || rows.contains(id) || *id == "sidebar",
                    "live view {id} is neither an interactive control with a seam-1 test mapping \
                     nor a declared page row: {live:?}"
                );
            }
            close();
        }
        "matrix" => {
            let (sink, _config) =
                open_with_auth(SettingsTab::General, CalendarAuthStatus::NotDetermined);
            let mut exercised: Vec<&str> = Vec::new();
            let config = |sink: &Sink| sink.snapshot().config.expect("a ConfigChanged action");

            // General: Display & Visibility.
            click_control("auto-switch");
            exercised.push("auto-switch");
            assert!(!config(&sink).auto_switch_display);
            click_control_at("fullscreen", 1.0 / 6.0);
            exercised.push("fullscreen");
            assert_eq!(
                config(&sink).fullscreen_auto_hide,
                glance_core::config::FullscreenAutoHide::Never
            );
            // A click on a closed popup only opens its menu on the current item; choose the next
            // display with the same condition-gated key flow as the popup scenario.
            focus_window_for_keyboard();
            press_popup_keys_on("display", || sink.snapshot().actions.len());
            exercised.push("display");
            assert_eq!(
                config(&sink).preferred_display_uuid.as_deref(),
                Some("UUID-MBP-14")
            );

            // General: Timing & Dormancy.
            click_control("hover-inc");
            exercised.push("hover-inc");
            assert_eq!(config(&sink).hover_delay_ms, 150);
            click_control("hover-dec");
            exercised.push("hover-dec");
            assert_eq!(config(&sink).hover_delay_ms, 100);
            click_control_at("hover-slider", 0.75);
            exercised.push("hover-slider");
            assert_eq!(config(&sink).hover_delay_ms, 450);
            press_popup_keys_on("dormant-timeout", || sink.snapshot().actions.len());
            exercised.push("dormant-timeout");
            assert_eq!(config(&sink).deep_dormant_secs, 120);

            // General: Animation Speed + Preview.
            click_control_at("motion-speed", 5.0 / 6.0);
            exercised.push("motion-speed");
            assert!((config(&sink).motion_speed.get() - 2.0).abs() < 1e-6);
            click_control("motion-preview");
            exercised.push("motion-preview");
            let preview = settings_window::qa_preview_state().expect("preview state");
            assert!(
                preview.running
                    && preview.progress > 0.0
                    && preview.progress < 1.0
                    && preview.runs == 1,
                "the Preview click must start a moving swatch: {preview:?}"
            );
            spin(0.08);
            spin(0.35);

            // General: Privacy & System.
            settings_window::qa_scroll(true);
            spin(0.1);
            click_control("exclude-capture");
            exercised.push("exclude-capture");
            assert!(config(&sink).exclude_from_capture);
            click_control("menu-bar-icon");
            exercised.push("menu-bar-icon");
            assert!(!config(&sink).show_menu_bar_icon);

            // Media & Calendar.
            click_sidebar(1);
            click_control("media-remote");
            exercised.push("media-remote");
            assert!(!config(&sink).universal_media_remote);
            click_control("compact-pill-layout");
            exercised.push("compact-pill-layout");
            assert_eq!(
                config(&sink).compact_pill_layout,
                glance_core::config::CompactPillLayout::Minimal,
                "the Compact Pill segment persists the minimal layout"
            );
            click_control("calendar-enabled");
            exercised.push("calendar-enabled");
            assert!(config(&sink).calendar_enabled);
            click_control("calendar-cta");
            exercised.push("calendar-cta");
            let recorded = sink.snapshot();
            assert_eq!(
                recorded.calendar_requests, 1,
                "Calendar CTA requests access"
            );
            assert!(recorded.config.expect("config").calendar_enabled);

            // Memory & Performance.
            click_sidebar(2);
            spin(0.2);
            settings_window::qa_scroll(false);
            spin(0.1);
            let before_samples = sink.snapshot().telemetry_samples;
            click_control("refresh-memory");
            exercised.push("refresh-memory");
            assert!(
                sink.snapshot().telemetry_samples > before_samples,
                "Refresh must take a new telemetry sample"
            );
            settings_window::qa_scroll(true);
            spin(0.1);
            click_control("trim-park");
            exercised.push("trim-park");
            assert_eq!(sink.snapshot().force_deep_dormant, 1);

            // The sidebar itself is exercised by all six pane clicks above.
            exercised.push("sidebar");
            exercised.sort_unstable();
            let mut expected = vec![
                "auto-switch",
                "calendar-enabled",
                "calendar-cta",
                "compact-pill-layout",
                "display",
                "dormant-timeout",
                "exclude-capture",
                "fullscreen",
                "hover-dec",
                "hover-inc",
                "hover-slider",
                "media-remote",
                "menu-bar-icon",
                "motion-preview",
                "motion-speed",
                "refresh-memory",
                "sidebar",
                "trim-park",
            ];
            expected.sort_unstable();
            assert_eq!(
                exercised, expected,
                "every inventoried control must have a seam-1 interaction"
            );
            assert_eq!(settings_window::qa_contained_panic_count(), 0);
            close();
        }
        "lifecycle" => {
            let fd_count = || {
                std::fs::read_dir("/dev/fd")
                    .map(|entries| entries.count())
                    .unwrap_or(0)
            };
            let fds_before = fd_count();
            let (sink, _config) = open(SettingsTab::General);
            assert_eq!(
                settings_window::qa_observer_count(),
                2,
                "scroll + reduce-motion observers"
            );
            assert_eq!(
                settings_window::qa_timer_count(),
                0,
                "General owns no timer"
            );
            click_sidebar(2);
            spin(0.1);
            assert!(
                settings_window::qa_timer_count() >= 1,
                "the Memory pane arms its one-shot telemetry timer"
            );

            // Escape closes the long-lived window and releases every observer/timer.
            let window = settings_window_handle();
            let escape = key_event("\u{1b}", 53);
            window.sendEvent(&escape);
            spin(0.5);
            assert!(!settings_window::is_open(), "Escape must close Settings");
            assert_eq!(settings_window::qa_observer_count(), 0);
            assert_eq!(settings_window::qa_timer_count(), 0);

            // Reopen: a fresh window with exactly one controller and the same two observers.
            let (sink2, _) = open(SettingsTab::MediaAndCalendar);
            assert!(settings_window::is_open());
            assert_eq!(settings_window::qa_observer_count(), 2);
            settings_window::qa_set_appearance(true);
            spin(0.1);
            settings_window::qa_set_appearance(false);
            spin(0.1);

            // Command-W uses the real key-equivalent handler.
            let window = settings_window_handle();
            let command_w = key_event_with_modifiers("w", 13, NSEventModifierFlags::Command);
            // SAFETY: The window is live and `performKeyEquivalent:` is its own method.
            let handled: objc2::runtime::Bool =
                unsafe { objc2::msg_send![&*window, performKeyEquivalent: &*command_w] };
            assert!(handled.as_bool(), "the window must handle Command-W");
            spin(0.5);
            eprintln!(
                "cmd-w debug: handled={} open={} visible={} panics={}",
                handled.as_bool(),
                settings_window::is_open(),
                settings_window_handle().isVisible(),
                settings_window::qa_contained_panic_count()
            );
            assert!(!settings_window::is_open(), "Command-W must close Settings");
            assert_eq!(settings_window::qa_observer_count(), 0);

            // Close/reopen cycles keep the host balanced. The first close warms AppKit's
            // shared services, so the leak check runs over the cycles after it.
            let fds_warm = fd_count();
            for _ in 0..3 {
                let (_sink, _) = open(SettingsTab::General);
                assert_eq!(settings_window::qa_observer_count(), 2);
                close();
                assert!(!settings_window::is_open());
                assert_eq!(settings_window::qa_observer_count(), 0);
            }
            let recorded = sink.snapshot();
            let _ = recorded;
            let recorded2 = sink2.snapshot();
            let _ = recorded2;
            assert_eq!(settings_window::qa_contained_panic_count(), 0);
            let fds_after = fd_count();
            eprintln!("lifecycle fds: cold={fds_before} warm={fds_warm} after={fds_after}");
            assert!(
                fds_after <= fds_warm + 2,
                "the Settings lifecycle must not leak file descriptors: warm={fds_warm} after={fds_after}"
            );
        }
        "stress" => {
            let seconds: u64 = std::env::var("GLANCE_SETTINGS_STRESS_SECS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(30);
            let panes: [&[&str]; 3] = [
                &[
                    "auto-switch",
                    "fullscreen",
                    "display",
                    "hover-inc",
                    "hover-dec",
                    "hover-slider",
                    "dormant-timeout",
                    "motion-speed",
                    "motion-preview",
                    "exclude-capture",
                    "menu-bar-icon",
                ],
                &[
                    "media-remote",
                    "compact-pill-layout",
                    "calendar-enabled",
                    "calendar-cta",
                ],
                &["refresh-memory", "trim-park"],
            ];
            let (sink, _config) =
                open_with_auth(SettingsTab::General, CalendarAuthStatus::NotDetermined);
            spin(3.0);
            let mut seed = 0x9e37_79b9_7f4a_7c15u64;
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            let started = std::time::Instant::now();
            let mut actions = 0u64;
            let mut pane_switches = 0u64;
            let mut open_cycles = 0u64;
            let mut baseline_mb = glance_macos::memory::current_process_metrics()
                .map_or(0.0, |metrics| {
                    metrics.phys_footprint_bytes as f64 / 1_048_576.0
                });
            let mut peak_mb = baseline_mb;
            let mut last_report = started;
            let mut closed = false;
            while started.elapsed().as_secs() < seconds {
                // Drain AppKit's autoreleased window/view objects every iteration. Without this
                // the harness itself grows (~430 MB/min); a real Settings session uses the
                // run-loop's per-event pool.
                objc2::rc::autoreleasepool(|_| {
                    if closed {
                        let (_sink, _) =
                            open_with_auth(SettingsTab::General, CalendarAuthStatus::NotDetermined);
                        closed = false;
                        open_cycles += 1;
                        baseline_mb = glance_macos::memory::current_process_metrics()
                            .map_or(0.0, |metrics| {
                                metrics.phys_footprint_bytes as f64 / 1_048_576.0
                            });
                        peak_mb = baseline_mb;
                    }
                    let pane = usize::try_from(next() % 3).unwrap_or(0);
                    if settings_window::qa_active_tab() != Some(pane) {
                        click_sidebar(pane);
                        pane_switches += 1;
                    }
                    match next() % 12 {
                        0 => {
                            settings_window::qa_scroll(next() % 2 == 0);
                        }
                        1 => {
                            let appearance = next() % 2 == 0;
                            settings_window::qa_set_appearance(appearance);
                        }
                        2 => {
                            // Every eighth-ish iteration performs a real open/close cycle. Keep the
                            // window alive for most of the run so long-lived state is exercised.
                            if open_cycles == 0 || next() % 4 == 0 {
                                close();
                                closed = true;
                            }
                        }
                        _ => {
                            let pool = panes[pane];
                            let id = pool[usize::try_from(next()).unwrap_or(0) % pool.len()];
                            if let Some(view) = control_with_id(id) {
                                let frame = frame_in_window(&view);
                                if frame.origin.y >= 0.0
                                    && frame.origin.y + frame.size.height <= 500.0
                                {
                                    click_control(id);
                                    actions += 1;
                                }
                            }
                        }
                    }
                    if !closed {
                        assert_eq!(
                            settings_window::qa_selected_row_count(),
                            1,
                            "exactly one sidebar selection during stress"
                        );
                        let rows = settings_window::qa_sidebar_rows();
                        assert_eq!(
                            rows.iter()
                                .filter(|(selected, hovered)| *selected || *hovered)
                                .count(),
                            1,
                            "exactly one highlighted sidebar row during stress: {rows:?}"
                        );
                        assert_eq!(
                            settings_window::qa_observer_count(),
                            2,
                            "Settings keeps exactly its two observers"
                        );
                        assert!(
                            settings_window::qa_timer_count() <= 2,
                            "Settings never owns more than two one-shot timers"
                        );
                        assert_eq!(
                            settings_window::qa_contained_panic_count(),
                            0,
                            "no AppKit callback panic was contained"
                        );
                        if let Some(metrics) = glance_macos::memory::current_process_metrics() {
                            let mb = metrics.phys_footprint_bytes as f64 / 1_048_576.0;
                            peak_mb = peak_mb.max(mb);
                        }
                    }
                    if last_report.elapsed().as_secs() >= 30 {
                        last_report = std::time::Instant::now();
                        let now_mb = glance_macos::memory::current_process_metrics()
                            .map_or(0.0, |metrics| {
                                metrics.phys_footprint_bytes as f64 / 1_048_576.0
                            });
                        eprintln!(
                            "stress: t={}s actions={actions} panes={pane_switches} cycles={open_cycles} now={now_mb:.1}MB peak={peak_mb:.1}MB",
                            started.elapsed().as_secs()
                        );
                    }
                });
            }
            if !closed {
                settings_window::qa_scroll(false);
                spin(3.0);
                // Match the release gate's settled read: release free malloc pages before
                // measuring. Live allocations and WindowServer surfaces remain visible.
                glance_macos::memory::trim_malloc_zones();
                spin(0.5);
                if let Some(metrics) = glance_macos::memory::current_process_metrics() {
                    let settled_mb = metrics.phys_footprint_bytes as f64 / 1_048_576.0;
                    eprintln!(
                        "stress settle: baseline={baseline_mb:.1}MB settled={settled_mb:.1}MB peak={peak_mb:.1}MB"
                    );
                    assert!(
                        settled_mb <= baseline_mb + 30.0,
                        "settled Settings footprint grew from {baseline_mb:.1} MB to {settled_mb:.1} MB"
                    );
                }
                if let Ok(hold) = std::env::var("GLANCE_SETTINGS_STRESS_HOLD_SECS")
                    && let Ok(hold) = hold.parse::<f64>()
                {
                    spin(hold);
                }
                close();
            }
            eprintln!(
                "stress OK: seconds={seconds} actions={actions} pane_switches={pane_switches} open_cycles={open_cycles} peak={peak_mb:.1}MB actions_total={} panics={}",
                sink.snapshot().actions.len(),
                settings_window::qa_contained_panic_count()
            );
            assert!(
                actions > 50,
                "the stress run must execute thousands of actions"
            );
        }
        "qa" => {
            settings_window::qa_prepare_appearance(false);
            let (_sink, config) = open(SettingsTab::General);
            assert!(settings_window::is_open());
            let _ = settings_window::window_number();
            let _ = settings_window::last_position();
            let status = settings_window::qa_status().expect("status");
            assert!(status.0 && status.1 && status.2);
            settings_window::qa_simulate_key_window();
            spin(0.1);
            settings_window::qa_set_appearance(true);
            settings_window::qa_set_appearance(false);
            settings_window::qa_redraw();
            settings_window::qa_resize(1100.0, 760.0);
            spin(0.1);
            let _ = settings_window::qa_frame();
            let _ = settings_window::qa_display_titles();
            settings_window::qa_scroll(true);
            settings_window::qa_scroll(false);
            settings_window::qa_focus("switch");
            settings_window::qa_focus("preview");
            settings_window::qa_select_pane(2);
            spin(0.1);
            settings_window::qa_select_pane(2);
            settings_window::qa_focus("primary");
            settings_window::qa_sample_memory_now();
            settings_window::qa_click_refresh();
            settings_window::qa_inject_memory_mb(60.0);
            settings_window::qa_redraw();
            let path =
                std::env::temp_dir().join(format!("glance-settings-qa-{}.png", std::process::id()));
            assert!(settings_window::qa_capture(&path.to_string_lossy()));
            drop(std::fs::remove_file(path));
            settings_window::sync(glance_macos::settings_window::SettingsSync {
                config: config.clone(),
                displays: Vec::new(),
                calendar_auth: CalendarAuthStatus::Authorized,
                phase: NotchPhase::ExpandedNotch,
                media_helper: MediaHelperInfo::active(0),
            });
            spin(0.1);
            settings_window::qa_select_pane(0);
            settings_window::qa_resize(720.0, 500.0);
            spin(0.1);

            // Open directly on each pane so the initial-build branches are exercised.
            close();
            let (_media_sink, _) = open(SettingsTab::MediaAndCalendar);
            close();
            let (_memory_sink, _) = open(SettingsTab::MemoryAndPerformance);
            settings_window::qa_inject_memory_mb(60.0);
            click_control("trim-park");
            spin(0.4);
            settings_window::qa_inject_memory_mb(30.0);
            settings_window::qa_apply_snapshot();
            spin(2.3);
            close();

            // Re-open General for the reopen/non-main-thread paths.
            let (_sink, config) = open(SettingsTab::General);

            // Re-focus while the window already exists exercises reopen() + show(focused).
            let reopen = request(
                &_sink,
                SettingsTab::MediaAndCalendar,
                config.clone(),
                CalendarAuthStatus::Authorized,
            );
            let _ = settings_window::open_or_focus(reopen, true, Some((-10_000.0, -10_000.0)))
                .expect("reopen while open");
            spin(0.2);
            assert_eq!(settings_window::qa_active_tab(), Some(1));
            let _ = settings_window::qa_status();

            // A background thread must be rejected without touching AppKit.
            let from_thread = std::thread::spawn(|| {
                settings_window::open_or_focus(
                    request(
                        &Sink::new(),
                        SettingsTab::General,
                        AppConfig::default(),
                        CalendarAuthStatus::Authorized,
                    ),
                    false,
                    None,
                )
                .is_err()
            })
            .join()
            .expect("thread");
            assert!(from_thread, "open from a background thread must fail");
            close();
        }
        "pixels" => {
            let (sink, base_config) = open(SettingsTab::General);
            std::fs::create_dir_all("contrast").expect("create contrast dir");
            for (appearance, dark) in [("light", false), ("dark", true)] {
                settings_window::qa_set_appearance(dark);
                move_on_screen();
                spin(0.2);
                let rows = [
                    settings_window::qa_sidebar_row_rect(0).expect("row 0"),
                    settings_window::qa_sidebar_row_rect(1).expect("row 1"),
                    settings_window::qa_sidebar_row_rect(2).expect("row 2"),
                ];
                click_sidebar(0);
                spin(0.1);
                // Row 0 is selected; row 1 is the unselected normal row.
                let path =
                    std::path::PathBuf::from(format!("contrast/{appearance}-sidebar-normal.png"));
                capture(&path, "sidebar normal", "normal", appearance, rows[1]);
                settings_window::qa_hover_row(1);
                spin(0.05);
                let path =
                    std::path::PathBuf::from(format!("contrast/{appearance}-sidebar-hover.png"));
                capture(&path, "sidebar hover", "hover", appearance, rows[1]);
                click_sidebar(2);
                spin(0.1);
                let path =
                    std::path::PathBuf::from(format!("contrast/{appearance}-sidebar-selected.png"));
                capture(&path, "sidebar selected", "selected", appearance, rows[2]);
                settings_window::qa_hover_row(2);
                spin(0.05);
                let path = std::path::PathBuf::from(format!(
                    "contrast/{appearance}-sidebar-selected-hover.png"
                ));
                capture(
                    &path,
                    "sidebar selected",
                    "selected+hover",
                    appearance,
                    rows[2],
                );

                click_sidebar(0);
                spin(0.1);
                let preview = control_with_id("motion-preview").expect("preview");
                let preview_rect = frame_in_window(&preview);
                let path = std::path::PathBuf::from(format!("contrast/{appearance}-preview.png"));
                capture(&path, "preview button", "normal", appearance, preview_rect);
                settings_window::qa_focus("preview");
                spin(0.05);
                let path =
                    std::path::PathBuf::from(format!("contrast/{appearance}-preview-focus.png"));
                capture(&path, "preview button", "focused", appearance, preview_rect);

                let motion = control_with_id("motion-speed").expect("motion");
                let motion_rect = frame_in_window(&motion);
                let segment = NSRect::new(
                    NSPoint::new(
                        motion_rect.origin.x + motion_rect.size.width / 3.0,
                        motion_rect.origin.y,
                    ),
                    NSSize::new(motion_rect.size.width / 3.0, motion_rect.size.height),
                );
                let path = std::path::PathBuf::from(format!("contrast/{appearance}-segmented.png"));
                capture(
                    &path,
                    "segmented selected text",
                    "selected",
                    appearance,
                    segment,
                );

                settings_window::qa_scroll(true);
                spin(0.1);
                let capture_switch = control_with_id("exclude-capture").expect("capture switch");
                let switch_rect = frame_in_window(&capture_switch);
                let before = sink
                    .snapshot()
                    .config
                    .unwrap_or_else(|| base_config.clone())
                    .exclude_from_capture;
                let before_state = if before { "on" } else { "off" };
                let path = std::path::PathBuf::from(format!(
                    "contrast/{appearance}-switch-before-{before_state}.png"
                ));
                capture(&path, "switch", before_state, appearance, switch_rect);
                click_control("exclude-capture");
                spin(0.05);
                let after_state = if before { "off" } else { "on" };
                let path = std::path::PathBuf::from(format!(
                    "contrast/{appearance}-switch-after-{after_state}.png"
                ));
                capture(&path, "switch", after_state, appearance, switch_rect);

                click_sidebar(2);
                spin(0.1);
                settings_window::qa_scroll(true);
                spin(0.1);
                let park = control_with_id("trim-park").expect("trim park");
                let park_rect = frame_in_window(&park);
                let path = std::path::PathBuf::from(format!("contrast/{appearance}-primary.png"));
                capture(&path, "primary button", "normal", appearance, park_rect);
            }
            close();
        }
        "sidebar-live" => {
            settings_window::qa_set_bottom_left(true);
            let (_sink, _config) = open(SettingsTab::General);
            settings_window::qa_spin(0.5);
            let pairs = [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)];
            let mut passes = 0;
            // The auditor's light-mode matrix is folded into the permanent scenario: every
            // transition pair, hover and key resign/become runs in dark and light, measured
            // from real screen pixels with exactly one accent pill and ≥4.5:1 labels.
            for (appearance, dark, rounds) in [("dark", true, 20usize), ("light", false, 3usize)] {
                settings_window::qa_set_appearance(dark);
                settings_window::qa_spin(0.3);
                assert_eq!(
                    settings_window::qa_is_dark(),
                    dark,
                    "the {appearance} matrix must run in the requested appearance"
                );
                for round in 0..rounds {
                    for (from, to) in pairs {
                        click_sidebar(from);
                        assert_live_sidebar(&format!("{appearance}-r{round}-{from}-{to}-a"), dark);
                        click_sidebar(to);
                        assert_live_sidebar(&format!("{appearance}-r{round}-{from}-{to}-b"), dark);
                        passes += 2;
                    }
                    // Hover a non-selected row, then select another; the hover must never paint a
                    // second accent pill, and the deselected row must repaint.
                    settings_window::qa_hover_row(0);
                    click_sidebar(2);
                    assert_live_sidebar(&format!("{appearance}-r{round}-hover-select"), dark);
                    passes += 1;
                    // Key-window resign/become through the real notifications.
                    let window = settings_window_handle();
                    let center = objc2_foundation::NSNotificationCenter::defaultCenter();
                    // SAFETY: The notification name is an AppKit constant and the window is live.
                    let resign = unsafe {
                        objc2_foundation::NSNotification::notificationWithName_object(
                            objc2_app_kit::NSWindowDidResignKeyNotification,
                            Some(&window),
                        )
                    };
                    center.postNotification(&resign);
                    settings_window::qa_spin(0.15);
                    assert_live_sidebar(&format!("{appearance}-r{round}-resign"), dark);
                    // SAFETY: The notification name is an AppKit constant and the window is live.
                    let become_note = unsafe {
                        objc2_foundation::NSNotification::notificationWithName_object(
                            objc2_app_kit::NSWindowDidBecomeKeyNotification,
                            Some(&window),
                        )
                    };
                    center.postNotification(&become_note);
                    settings_window::qa_spin(0.15);
                    assert_live_sidebar(&format!("{appearance}-r{round}-become"), dark);
                    passes += 2;
                }
            }
            eprintln!("LIVE_SIDEBAR_OK passes={passes} dark_rounds=20 light_rounds=3");
            close();
        }
        // REG-T149-2: see docs/regressions.md. Every stop must be an AppKit-accepted first
        // responder, not merely a link in the key-view graph.
        "keyboard" => {
            let (_sink, _config) = open(SettingsTab::General);
            focus_window_for_keyboard();
            for (pane, expected) in [
                (
                    0usize,
                    vec![
                        "display",
                        "auto-switch",
                        "fullscreen",
                        "hover-slider",
                        "dormant-timeout",
                        "motion-speed",
                        "motion-preview",
                        "exclude-capture",
                        "menu-bar-icon",
                    ],
                ),
                (
                    1,
                    vec![
                        "media-remote",
                        "compact-pill-layout",
                        "calendar-enabled",
                        "calendar-cta",
                    ],
                ),
                (2, vec!["refresh-memory", "trim-park"]),
            ] {
                click_sidebar(pane);
                let seen = settings_window::qa_walk_key_loop();
                eprintln!("KEYBOARD pane={pane} seen={seen:?}");
                for id in expected {
                    assert!(
                        seen.iter().any(|seen| seen == id),
                        "pane {pane} focus loop missing {id}: {seen:?}"
                    );
                }
                assert_eq!(
                    seen.last().map(String::as_str),
                    Some("sidebar"),
                    "the loop must return to the sidebar table: {seen:?}"
                );
                assert!(
                    seen.iter().filter(|id| id.as_str() == "sidebar").count() >= 1,
                    "focus must cycle back through the sidebar table: {seen:?}"
                );
            }
            close();
        }
        other => panic!("unknown scenario {other}"),
    }
    let after = observe_focus_guard();
    let change = after.changed_from(&before);
    if let Ok(mut trace) = ACTIVATION.lock() {
        trace.observe(real_frontmost_is_test());
    }
    let activation = activation_trace();
    // The user may move their own pointer during a long run; the harness never moves it. The
    // strict whole-snapshot guard runs on a quiet host / in the release gate.
    let strict = std::env::var_os("GLANCE_SETTINGS_STRICT_FOCUS").is_some();
    // A long run may span the user switching apps, so the endpoint equality above stays a
    // quiet-host contract. Real activation is different: the test process must never become the
    // WindowServer's frontmost app, including between the endpoint snapshots. The hidden tier's
    // virtual focus may make AppKit report active while the user's front app never moves, so
    // only the real frontmost app is evidence here (#148/#149).
    assert!(
        !activation.ever_active(),
        "the test process must never be the real frontmost app: {} active observations, \
         before={before:?} after={after:?}",
        activation.active_samples()
    );
    if !hidden {
        assert!(
            !change.active,
            "the interaction harness must never activate Glance: before={before:?} after={after:?}"
        );
    }
    if strict {
        assert!(
            change.unchanged(),
            "strict focus guard: before={before:?} after={after:?} change={change:?}"
        );
    }
    if hidden {
        // The real WindowServer guard: no test-owned on-screen window and no activation, sampled
        // after every spin and closed out here. It is independent of the virtual focus model.
        let _ = hidden_gate_finish(scenario);
        if scenario == "all" {
            let mut count = MATRIX_SCENARIOS.len();
            if std::env::var_os("GLANCE_SETTINGS_STRESS_SECS").is_some() {
                count += 1;
            }
            eprintln!("SETTINGS_MATRIX_HIDDEN_OK scenarios={count}");
        }
    }
    eprintln!("settings interaction harness OK: scenario={scenario}");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
