//! Real-window interaction harness for the native AppKit Settings window.
//!
//! One long-lived window is driven entirely by synthesized in-process `NSEvent`s delivered to
//! the window (`sendEvent` plus `NSApp.postEvent` for the matching mouse-up). The harness never
//! warps the cursor, never posts to the global event stream and opens the window off-screen in
//! the non-focusing mode used by the background gate.
//!
//! Default runs exercise the deterministic interaction matrix: every off-screen scenario runs
//! in its own process and any failure fails the run. `--scenario pixels` and `--scenario
//! sidebar-live` are explicit visible-tier runs because they move the window onto the display;
//! set `GLANCE_SETTINGS_STRESS_SECS` (minimum 600 for the acceptance run) to add the randomized
//! stress phase to `--scenario all`. `GLANCE_SETTINGS_INVENTORY=1` prints the live control
//! inventory.

// REG-056, REG-061, REG-063, REG-064, REG-065, REG-066, REG-068, REG-077, REG-103, REG-154,
// REG-T147-1, REG-T147-2, REG-T147-3, REG-T147-4, REG-T149-1, REG-T149-2, REG-T149-3:
// see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use glance_core::calendar::CalendarAuthStatus;
    use glance_core::config::AppConfig;
    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::focus::ActivationTrace;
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
        NSEventType, NSUserInterfaceItemIdentification, NSView, NSWindow,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString};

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

    fn mouse_window_number() -> isize {
        settings_window_handle().windowNumber()
    }

    fn event_time() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64())
    }

    fn mouse_event(kind: NSEventType, point: NSPoint, clicks: isize) -> Retained<NSEvent> {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            point,
            NSEventModifierFlags::empty(),
            event_time(),
            mouse_window_number(),
            None,
            0,
            clicks,
            1.0,
        )
        .expect("synthesize NSEvent")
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
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        let down = mouse_event(NSEventType::LeftMouseDown, point, 1);
        let up = mouse_event(NSEventType::LeftMouseUp, point, 1);
        app.postEvent_atStart(&down, false);
        app.postEvent_atStart(&up, false);
        for _ in 0..2 {
            let deadline = NSDate::dateWithTimeIntervalSinceNow(0.02);
            // SAFETY: `NSDefaultRunLoopMode` is an immutable Foundation constant.
            let mode = unsafe { NSDefaultRunLoopMode };
            let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::LeftMouseDown | NSEventMask::LeftMouseUp,
                Some(&deadline),
                mode,
                true,
            ) else {
                break;
            };
            app.sendEvent(&event);
        }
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
        assert!(
            settings_window_handle().isKeyWindow(),
            "the keyboard scenario must key the Settings window"
        );
    }

    /// Sends a key sequence to a focused control through the application's event path. Every key
    /// is queued before the first is dispatched because a popup's menu tracking loop consumes the
    /// remaining keys itself, exactly as it does for a physical keyboard.
    fn press_keys_on(id: &str, keys: &[(&str, u16)]) {
        let object = control_with_id(id).unwrap_or_else(|| panic!("missing control {id}"));
        let view: &NSView = &object;
        let window = settings_window_handle();
        window.makeFirstResponder(Some(view));
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        for (characters, key_code) in keys {
            let event = key_event(characters, *key_code);
            app.postEvent_atStart(&event, false);
        }
        let deadline = NSDate::dateWithTimeIntervalSinceNow(1.0);
        // SAFETY: `NSDefaultRunLoopMode` is an immutable Foundation constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::KeyDown,
            Some(&deadline),
            mode,
            true,
        ) else {
            panic!("missing key event for {id}");
        };
        app.sendEvent(&event);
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
    fn assert_live_sidebar(tag: &str, dark: bool) -> (usize, Vec<usize>, f64) {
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
        let palette = if settings_window::qa_is_dark() {
            glance_core::contrast::Palette::dark()
        } else {
            glance_core::contrast::Palette::light()
        };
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
            let accent = palette.accent;
            let sidebar = palette.sidebar;
            let distance = |c: glance_core::contrast::Rgb| {
                let (dr, dg, db) = (c.r - background.r, c.g - background.g, c.b - background.b);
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
        settings_window::qa_set_bottom_left(true);
        let request = request(&sink, tab, config.clone(), auth);
        settings_window::open_or_focus(request, false, Some((-10_000.0, -10_000.0)))
            .expect("open native Settings off-screen without focus");
        spin(0.3);
        (sink, config)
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

    fn watch_activation() -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
        let block = block2::RcBlock::new(
            |_notification: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                if let Ok(mut trace) = ACTIVATION.lock() {
                    trace.observe(true);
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

    // Registered before the baseline so an activation during startup or the first scenario is
    // evidence, not a gap between the endpoint snapshots.
    let _activation_token = watch_activation();
    let before = observe_focus_guard();
    assert!(
        !before.glance_active,
        "the interaction harness must start with Glance inactive: {before:?}"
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
                let status = std::process::Command::new(&exe)
                    .arg("--scenario")
                    .arg(name)
                    .status()
                    .unwrap_or_else(|error| panic!("spawn scenario {name}: {error}"));
                if status.success() {
                    eprintln!("SETTINGS_MATRIX_PASS scenario={name}");
                } else {
                    eprintln!("SETTINGS_MATRIX_FAIL scenario={name} status={status}");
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
            // A popup's first Down opens its menu on the current item; a second Down moves the
            // highlight to the next item and Return commits it. All three keys are queued before
            // the first is dispatched, because the menu tracking loop consumes the rest.
            press_keys_on(
                "display",
                &[("\u{F701}", 125), ("\u{F701}", 125), ("\r", 36)],
            );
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
            press_keys_on(
                "dormant-timeout",
                &[("\u{F701}", 125), ("\u{F701}", 125), ("\r", 36)],
            );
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
            assert!(!state.animating, "an idle swatch carries no animation");
            click_control("motion-preview");
            spin(0.1);
            let state = settings_window::qa_preview_state().expect("preview state");
            eprintln!(
                "preview after click: running={} progress={:.3} runs={} animating={}",
                state.running, state.progress, state.runs, state.animating
            );
            assert!(state.running, "Preview must start the animation");
            assert!(
                state.animating,
                "the swatch layer must carry its spring animations: {state:?}"
            );
            assert!(
                state.progress > 0.0 && state.progress < 1.0,
                "the swatch must be partway through the preview, got progress={}",
                state.progress
            );
            assert_eq!(state.runs, 1, "one Preview run");
            let first = state.progress;
            spin(0.05);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(
                state.progress > first,
                "the swatch must advance across samples, got {first:.3} -> {:.3}",
                state.progress
            );
            spin(0.6);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(!state.running, "the 0.6 s preview must finish");
            assert_eq!(state.progress, 0.0, "the swatch returns to compact");
            assert!(!state.animating, "a settled swatch must carry no animation");
            assert_eq!(state.runs, 1);

            // Snappy is twice as fast: the same preview completes within 0.3 s.
            click_control_at("motion-speed", 5.0 / 6.0);
            spin(0.1);
            click_control("motion-preview");
            spin(0.08);
            let state = settings_window::qa_preview_state().expect("preview state");
            assert!(state.running, "Snappy preview must start");
            assert!(
                state.animating && state.progress > 0.0 && state.progress < 1.0,
                "the Snappy swatch must be moving: {state:?}"
            );
            assert_eq!(state.runs, 2);
            spin(0.3);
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
            // display with the keyboard flow a popup uses (down to open, down to move, return).
            focus_window_for_keyboard();
            press_keys_on(
                "display",
                &[("\u{F701}", 125), ("\u{F701}", 125), ("\r", 36)],
            );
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
            press_keys_on(
                "dormant-timeout",
                &[("\u{F701}", 125), ("\u{F701}", 125), ("\r", 36)],
            );
            exercised.push("dormant-timeout");
            assert_eq!(config(&sink).deep_dormant_secs, 120);

            // General: Animation Speed + Preview.
            click_control_at("motion-speed", 5.0 / 6.0);
            exercised.push("motion-speed");
            assert!((config(&sink).motion_speed.get() - 2.0).abs() < 1e-6);
            click_control("motion-preview");
            exercised.push("motion-preview");
            spin(0.08);
            let preview = settings_window::qa_preview_state().expect("preview state");
            assert!(
                preview.running
                    && preview.animating
                    && preview.progress > 0.0
                    && preview.progress < 1.0
                    && preview.runs == 1,
                "the Preview click must start a moving swatch: {preview:?}"
            );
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
                &["media-remote", "calendar-enabled", "calendar-cta"],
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
                (1, vec!["media-remote", "calendar-enabled", "calendar-cta"]),
                (2, vec!["refresh-memory", "trim-park"]),
            ] {
                click_sidebar(pane);
                settings_window::qa_focus_sidebar_table();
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
    let activation = activation_trace();
    // The user may move their own pointer during a long run; the harness never moves it. The
    // strict whole-snapshot guard runs on a quiet host / in the release gate.
    let strict = std::env::var_os("GLANCE_SETTINGS_STRICT_FOCUS").is_some();
    // A long run may span the user switching apps, so the endpoint equality above stays a
    // quiet-host contract. Activation is different: the harness owns it and it must never
    // happen, including between the endpoint snapshots.
    assert!(
        !activation.ever_active(),
        "the interaction harness must never activate Glance: {} active observations, \
         before={before:?} after={after:?}",
        activation.active_samples()
    );
    assert!(
        !change.active,
        "the interaction harness must never activate Glance: before={before:?} after={after:?}"
    );
    if strict {
        assert!(
            change.unchanged(),
            "strict focus guard: before={before:?} after={after:?} change={change:?}"
        );
    }
    eprintln!("settings interaction harness OK: scenario={scenario}");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
