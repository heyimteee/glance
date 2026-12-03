//! Live AppKit protocol check for the #84 Settings hover handoff.
//!
//! Opt-in with `GLANCE_SETTINGS_PROTOCOL=1` (normal test runs do nothing). It proves the two
//! close paths that never reach AppKit's `windowWillClose:` in the field:
//!
//! 1. closing while the staged build has not ordered the panel front (no window or not visible)
//!    still runs the close callback exactly once, and no window is shown afterwards;
//! 2. a visible close runs it once;
//! 3. losing key and regaining it report `on_focus_change(false/true)` so the machine can
//!    re-arm hover when Settings is no longer frontmost-modal.
//!
//! The window is placed at the screen's bottom-left before ordering front, per the harness
//! rules, and the process never activates another app.

// REG-026: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use glance_core::calendar::CalendarAuthStatus;
    use glance_core::config::AppConfig;
    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::machine::NotchPhase;
    use glance_core::media_adapter::MediaHelperInfo;
    use glance_core::platform::SettingsTab;
    use glance_core::telemetry::MemoryTelemetry;
    use glance_macos::settings_window::{self, SettingsRequest};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWindow};

    if std::env::var_os("GLANCE_SETTINGS_PROTOCOL").is_none() {
        eprintln!("settings_hover_protocol_live: GLANCE_SETTINGS_PROTOCOL unset, skipping");
        return;
    }

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    settings_window::qa_set_bottom_left(true);

    let displays = vec![DisplayGeometry {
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
    }];

    let closes = Arc::new(AtomicU64::new(0));
    let focus_events: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));

    let request = |closes: Arc<AtomicU64>, focus_events: Arc<Mutex<Vec<bool>>>| SettingsRequest {
        config: AppConfig::default(),
        displays: displays.clone(),
        calendar_auth: CalendarAuthStatus::Authorized,
        phase: NotchPhase::WarmDormant,
        media_helper: MediaHelperInfo::idle(),
        tab: SettingsTab::General,
        action_sink: Arc::new(|_| {}),
        telemetry_sampler: Arc::new(|phase, seq| MemoryTelemetry {
            footprint_bytes: 0,
            footprint_peak_bytes: 0,
            resident_bytes: 0,
            cpu_pct: 0.0,
            open_fds: 0,
            heap_live_bytes: 0,
            artwork_bytes: 0,
            shelf_thumbnail_bytes: 0,
            gpu_driver_bytes: 0,
            unaccounted_bytes: None,
            phase,
            sample_seq: seq,
        }),
        light_sampler: Arc::new(|| glance_core::settings::SettingsLightUsage {
            footprint_bytes: 0,
            footprint_peak_bytes: 0,
            resident_bytes: 0,
            cpu_pct: 0.0,
            open_fds: 0,
        }),
        on_close: {
            let closes = Arc::clone(&closes);
            Arc::new(move || {
                closes.fetch_add(1, Ordering::SeqCst);
            })
        },
        on_focus_change: Arc::new(move |frontmost| {
            focus_events
                .lock()
                .expect("focus events lock")
                .push(frontmost);
        }),
        on_recheck_calendar: Arc::new(|| {}),
    };

    let wait = |limit: Duration, mut done: Box<dyn FnMut() -> bool>| -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if done() {
                return true;
            }
            settings_window::qa_spin(0.02);
        }
        false
    };
    let settings_windows = || -> Vec<objc2::rc::Retained<NSWindow>> {
        app.windows()
            .iter()
            .filter(|window| window.title().to_string() == "Glance Settings")
            .collect()
    };

    let mut failures: Vec<String> = Vec::new();

    // Case 1: close in the same turn as the open, before the staged build orders the panel.
    let staged = settings_window::open_or_focus(
        request(Arc::clone(&closes), Arc::clone(&focus_events)),
        true,
        None,
    )
    .expect("open settings");
    settings_window::close_active();
    if !wait(Duration::from_secs(2), Box::new(|| !staged.is_open())) {
        failures.push("staged-build close left a registered window".into());
    }
    settings_window::qa_spin(0.5);
    if closes.load(Ordering::SeqCst) != 1 {
        failures.push(format!(
            "staged-build close ran the close callback {} times, want 1",
            closes.load(Ordering::SeqCst)
        ));
    }
    if settings_windows().iter().any(|window| window.isVisible()) {
        failures.push("a window appeared after the staged-build close".into());
    }

    // Case 2: a normal visible close runs the callback once more.
    let visible = settings_window::open_or_focus(
        request(Arc::clone(&closes), Arc::clone(&focus_events)),
        true,
        None,
    )
    .expect("reopen settings");
    if !wait(Duration::from_secs(3), Box::new(|| visible.is_ready())) {
        failures.push("settings never became ready".into());
    }
    settings_window::qa_spin(0.2);
    settings_window::close_active();
    if !wait(Duration::from_secs(3), Box::new(|| !visible.is_open())) {
        failures.push("visible close left a registered window".into());
    }
    settings_window::qa_spin(0.3);
    if closes.load(Ordering::SeqCst) != 2 {
        failures.push(format!(
            "visible close ran the close callback {} times, want 2",
            closes.load(Ordering::SeqCst)
        ));
    }

    // Case 3: key/resign reports frontmost transitions without closing the window.
    focus_events.lock().expect("focus lock").clear();
    let focus_status = settings_window::open_or_focus(
        request(Arc::clone(&closes), Arc::clone(&focus_events)),
        true,
        None,
    )
    .expect("open settings for focus");
    if !wait(Duration::from_secs(3), Box::new(|| focus_status.is_ready())) {
        failures.push("settings never became ready for focus".into());
    }
    settings_window::qa_spin(0.2);
    let window = settings_windows().into_iter().next();
    if let Some(window) = window {
        window.makeKeyAndOrderFront(None);
        settings_window::qa_spin(0.2);
        window.resignKeyWindow();
        settings_window::qa_spin(0.2);
    } else {
        failures.push("no Settings window for the focus check".into());
    }
    let events = focus_events.lock().expect("focus lock").clone();
    if !events.contains(&true) {
        failures.push(format!("no become-key event: {events:?}"));
    }
    if !events.last().is_some_and(|frontmost| !frontmost) {
        failures.push(format!("no resign-key event: {events:?}"));
    }
    settings_window::close_active();
    let _ = wait(Duration::from_secs(2), Box::new(|| !focus_status.is_open()));

    if failures.is_empty() {
        eprintln!("SETTINGS_HOVER_PROTOCOL PASS");
        std::process::exit(0);
    }
    for failure in &failures {
        eprintln!("SETTINGS_HOVER_PROTOCOL FAIL: {failure}");
    }
    std::process::exit(3);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
