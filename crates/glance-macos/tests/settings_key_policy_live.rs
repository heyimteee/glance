//! Hidden-tier behavioural check for the Settings focus rule (#155).
//!
//! This runs the real Settings panel through the module's public open path with the virtual
//! session's app inactive: the user's frontmost app owns the keyboard. It asserts that a
//! user-initiated open orders the panel front but does not key it, that a keystroke is not
//! routed to Settings, that the first click is delivered to the control under the pointer and
//! acts before the panel keys, and that activating Glance first keeps the delivered key-on-open
//! behaviour. Closing must not activate or deactivate anything (REG-195).
//!
//! The virtual-session dylib is mandatory and hidden mode must be on: without it the test
//! refuses to create a window. Run it only through the hidden tier (below-wallpaper session),
//! never on the user's screen:
//!
//! ```text
//! GLANCE_SETTINGS_KEY_POLICY=1 GLANCE_VHIDDEN=1 GLANCE_VFOCUS=1 \
//! DYLD_INSERT_LIBRARIES=…/vpointer.dylib target/debug/deps/settings_key_policy_live-…
//! ```

// REG-T155-1, REG-T155-2: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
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
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
        NSWindow,
    };
    use objc2_foundation::{NSPoint, NSProcessInfo, NSString};

    if std::env::var_os("GLANCE_SETTINGS_KEY_POLICY").is_none() {
        eprintln!("settings_key_policy_live: GLANCE_SETTINGS_KEY_POLICY unset, skipping");
        return;
    }

    /// True only when the injected dylib is present and hidden mode is on.
    fn hidden_session_installed() -> bool {
        let name = std::ffi::CString::new("vp_hidden_enabled").expect("symbol name");
        // SAFETY: `RTLD_DEFAULT` resolves the dylib's `BOOL (void)` symbol; missing => null.
        unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
            if symbol.is_null() {
                return false;
            }
            let enabled: unsafe extern "C" fn() -> i8 = std::mem::transmute(symbol);
            enabled() != 0
        }
    }

    if !hidden_session_installed() {
        eprintln!(
            "settings_key_policy_live: refusing to open a window outside the hidden virtual session"
        );
        std::process::exit(64);
    }

    fn displays() -> Vec<DisplayGeometry> {
        vec![DisplayGeometry {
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
        }]
    }

    fn request() -> SettingsRequest {
        SettingsRequest {
            config: AppConfig::default(),
            displays: displays(),
            calendar_auth: CalendarAuthStatus::Authorized,
            phase: NotchPhase::WarmDormant,
            media_helper: MediaHelperInfo::idle(),
            tab: SettingsTab::General,
            action_sink: std::sync::Arc::new(|_| {}),
            telemetry_sampler: std::sync::Arc::new(|phase, seq| MemoryTelemetry {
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
            light_sampler: std::sync::Arc::new(|| glance_core::settings::SettingsLightUsage {
                footprint_bytes: 0,
                footprint_peak_bytes: 0,
                resident_bytes: 0,
                cpu_pct: 0.0,
                open_fds: 0,
            }),
            on_close: std::sync::Arc::new(|| {}),
            on_focus_change: std::sync::Arc::new(|_| {}),
            on_recheck_calendar: std::sync::Arc::new(|| {}),
        }
    }

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // The hidden dylib keeps the real session below the wallpaper; keep the off-screen origin
    // as a second barrier (the same convention as the hidden Settings matrix).
    settings_window::qa_set_bottom_left(false);

    let wait = |limit: Duration, mut done: Box<dyn FnMut() -> bool>| -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if done() {
                return true;
            }
            settings_window::qa_spin(0.02);
        }
        done()
    };
    fn find_window(app: &NSApplication, number: Option<u32>) -> Option<Retained<NSWindow>> {
        let number = number?;
        app.windows()
            .iter()
            .find(|window| u32::try_from(window.windowNumber()).ok() == Some(number))
    }
    let mut failures: Vec<String> = Vec::new();

    // Inactive half: another app owns the keyboard.
    let status = settings_window::open_or_focus(request(), true, Some((-10_000.0, -10_000.0)))
        .expect("open native Settings");
    if !wait(Duration::from_secs(4), Box::new(|| status.is_ready())) {
        failures.push(String::from("settings never became ready"));
    }
    settings_window::qa_spin(0.4);
    let Some(window) = find_window(&app, settings_window::window_number()) else {
        eprintln!("SETTINGS_KEY_POLICY FAIL: no Settings window");
        std::process::exit(3);
    };
    if app.isActive() {
        failures.push(String::from(
            "the inactive half started with Glance active; the hidden session must not activate",
        ));
    }
    if window.isKeyWindow() {
        failures.push(String::from(
            "a user open while Glance is inactive must not key the panel",
        ));
    }
    if app.keyWindow().is_some() {
        failures.push(String::from(
            "an inactive Glance must not own a key window after the open",
        ));
    }

    // A synthetic keystroke while another app is active must not be routed to Settings.
    let characters = NSString::from_str("x");
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            0,
            None,
            &characters,
            &characters,
            false,
            7,
        )
        .expect("synthesize key event");
    app.sendEvent(&event);
    settings_window::qa_spin(0.15);
    if app.keyWindow().is_some() {
        failures.push(String::from(
            "a keystroke must not create or move a key window while Glance is inactive",
        ));
    }

    // The first click is delivered to the control under the pointer and is acted on (the row
    // selects and the pane switches); only then may the panel become key. Becoming key alone is
    // not enough (#84). A sidebar row selects on mouse-down, so this click cannot stall in a
    // button tracking loop.
    let before_tab = settings_window::qa_active_tab();
    let window_was_key = window.isKeyWindow();
    let clicked = settings_window::gate::click_sidebar(1);
    // Page first, then keyboard (#155): the click's own dispatch changed the page. The handover
    // may already have keyed the panel by the time the synthetic click returns (its display link
    // can fire while the queued mouse-up drains); `reg-t155` asserts the product-log order that
    // proves the selection precedes the key transition.
    let after_click_tab = settings_window::qa_active_tab();
    settings_window::qa_spin(0.4);
    let after_tab = settings_window::qa_active_tab();
    if before_tab != Some(0) {
        failures.push(format!(
            "the inactive Settings open must start on General, got {before_tab:?}"
        ));
    }
    if window_was_key {
        failures.push(String::from(
            "the inactive Settings open must not be key before the first click",
        ));
    }
    if !clicked || after_click_tab != Some(1) || after_tab != Some(1) {
        failures.push(format!(
            "the first click must change the page before any key transition; before={before_tab:?} after={after_click_tab:?} after_key={after_tab:?}"
        ));
    }
    if app.isActive() {
        failures.push(String::from(
            "clicking into Settings must not activate Glance",
        ));
    }
    if !window.isKeyWindow() {
        failures.push(String::from(
            "after the user clicks into Settings the panel may become key",
        ));
    }
    if settings_window::qa_key_handover_phase()
        != Some(glance_core::settings::SettingsKeyPhase::Key)
    {
        failures.push(format!(
            "the click handover must finish at Key, got {:?}",
            settings_window::qa_key_handover_phase()
        ));
    }

    settings_window::close_active();
    if !wait(Duration::from_secs(3), Box::new(|| !status.is_open())) {
        failures.push(String::from("the inactive close left the window open"));
    }
    settings_window::qa_spin(0.2);
    if app.isActive() {
        failures.push(String::from(
            "closing Settings must not activate Glance (REG-195)",
        ));
    }

    // A click on harmless page chrome (empty space, not a control) must also hand the keyboard
    // over after its frame, without changing the page. This is the empty-space edge case.
    let status2 = settings_window::open_or_focus(request(), true, Some((-10_000.0, -10_000.0)))
        .expect("reopen native Settings for the empty-space click");
    if !wait(Duration::from_secs(4), Box::new(|| status2.is_ready())) {
        failures.push(String::from(
            "the empty-space Settings open never became ready",
        ));
    }
    settings_window::qa_spin(0.4);
    let empty_clicked = settings_window::gate::click_control("page-header");
    settings_window::qa_spin(0.5);
    let empty_window = find_window(&app, status2.window_number());
    if !empty_clicked {
        failures.push(String::from("the page-header click could not be delivered"));
    }
    if empty_window
        .as_ref()
        .is_none_or(|window| !window.isKeyWindow())
    {
        failures.push(String::from(
            "a click on empty Settings chrome must hand the keyboard over",
        ));
    }
    if app.isActive() {
        failures.push(String::from(
            "the empty-space click must not activate Glance",
        ));
    }
    if settings_window::qa_active_tab() != Some(0) {
        failures.push(String::from(
            "a click on page chrome must not change the page",
        ));
    }
    settings_window::close_active();
    let _ = wait(Duration::from_secs(3), Box::new(|| !status2.is_open()));
    settings_window::qa_spin(0.2);

    // Active half: Glance already owns activation, so the panel keeps the delivered key-on-open
    // behaviour. The hidden session models activation in-process; it never activates the real
    // app or moves the user's focus.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    settings_window::qa_spin(0.2);
    if !app.isActive() {
        failures.push(String::from(
            "the hidden session did not model Glance as active for the active half",
        ));
    }
    let active_status =
        settings_window::open_or_focus(request(), true, Some((-10_000.0, -10_000.0)))
            .expect("reopen native Settings");
    if !wait(
        Duration::from_secs(4),
        Box::new(|| active_status.is_ready()),
    ) {
        failures.push(String::from("the active Settings open never became ready"));
    }
    let keyed = wait(Duration::from_secs(3), {
        let app = app.clone();
        let number = active_status.window_number();
        Box::new(move || {
            find_window(&app, number).is_some_and(|window: Retained<NSWindow>| window.isKeyWindow())
        })
    });
    if !keyed {
        failures.push(String::from(
            "with Glance already active the Settings panel must be key on open",
        ));
    }
    if !app.isActive() {
        failures.push(String::from(
            "keying an active Glance's Settings panel must not change activation",
        ));
    }
    settings_window::close_active();
    if !wait(
        Duration::from_secs(3),
        Box::new(|| !active_status.is_open()),
    ) {
        failures.push(String::from("the active close left the window open"));
    }
    settings_window::qa_spin(0.2);
    if !app.isActive() {
        failures.push(String::from(
            "closing Settings must not deactivate or activate any app (REG-195)",
        ));
    }

    if failures.is_empty() {
        eprintln!("SETTINGS_KEY_POLICY PASS");
        std::process::exit(0);
    }
    for failure in &failures {
        eprintln!("SETTINGS_KEY_POLICY FAIL: {failure}");
    }
    std::process::exit(3);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
