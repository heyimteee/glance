//! Screenshot / lifecycle harness for the native AppKit Settings window.
//!
//! Default runs do nothing (no window, no cursor input). Set `GLANCE_SETTINGS_QA_DIR` to capture
//! the audited light/dark pane set at 720 and 1100 pt into that directory, then close and exit.
//! Set `GLANCE_SETTINGS_QA_CLOSE_ONLY=1` to only prove create/close teardown.

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use glance_core::calendar::CalendarAuthStatus;
    use glance_core::config::{AppConfig, FullscreenAutoHide};
    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::machine::NotchPhase;
    use glance_core::media_adapter::MediaHelperInfo;
    use glance_core::platform::SettingsTab;
    use glance_core::telemetry::MemoryTelemetry;
    use glance_macos::settings_window::{self, SettingsRequest};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
        NSRunningApplication,
    };

    let args: Vec<String> = std::env::args().collect();
    let arg_dir = args
        .iter()
        .position(|arg| arg == "--qa-dir")
        .and_then(|index| args.get(index + 1))
        .map(std::path::PathBuf::from);
    let Some(dir) = arg_dir
        .or_else(|| std::env::var_os("GLANCE_SETTINGS_QA_DIR").map(std::path::PathBuf::from))
    else {
        eprintln!("settings_window_qa_live: GLANCE_SETTINGS_QA_DIR unset, skipping");
        return;
    };
    drop(std::fs::create_dir_all(&dir));
    let capture_mode = std::env::var("GLANCE_VSESSION_CAPTURE").ok().as_deref() == Some("own");
    let capture = move |path: &str| {
        if capture_mode {
            settings_window::qa_capture_own(path)
        } else {
            settings_window::qa_capture(path)
        }
    };

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let displays = vec![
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
    ];
    let config = AppConfig {
        hover_delay_ms: 150,
        deep_dormant_secs: 30,
        fullscreen_auto_hide: FullscreenAutoHide::Never,
        exclude_from_capture: true,
        show_menu_bar_icon: true,
        preferred_display_uuid: None,
        auto_switch_display: true,
        calendar_enabled: true,
        universal_media_remote: false,
        ..AppConfig::default()
    };
    let samples = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&samples);
    let request = SettingsRequest {
        config,
        displays,
        calendar_auth: CalendarAuthStatus::Authorized,
        phase: NotchPhase::CompactPill,
        media_helper: MediaHelperInfo::active(126 * 1024),
        tab: SettingsTab::General,
        action_sink: Arc::new(|_| {}),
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
                unaccounted_bytes: None,
                phase,
                sample_seq: seq,
            }
        }),
        light_sampler: Arc::new(|| glance_core::settings::SettingsLightUsage {
            footprint_bytes: (38.2 * 1024.0 * 1024.0) as u64,
            footprint_peak_bytes: (41.7 * 1024.0 * 1024.0) as u64,
            resident_bytes: (52.9 * 1024.0 * 1024.0) as u64,
            cpu_pct: 0.02,
            open_fds: 17,
        }),
        on_close: Arc::new(|| eprintln!("settings_window_qa_live: CLOSED")),
        on_focus_change: Arc::new(|_| {}),
        on_recheck_calendar: Arc::new(|| {}),
    };
    settings_window::qa_set_bottom_left(true);
    let status = settings_window::open_or_focus(request, true, None).expect("open native settings");
    NSRunningApplication::currentApplication()
        .activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    settings_window::qa_spin(0.35);
    eprintln!(
        "settings_window_qa_live: OPEN ready={} displayed={:?} window={:?}",
        status.is_ready(),
        status.displayed_mb(),
        status.window_number()
    );

    if std::env::var_os("GLANCE_SETTINGS_QA_CLOSE_ONLY").is_some() {
        settings_window::close_active();
        settings_window::qa_spin(0.4);
        eprintln!(
            "settings_window_qa_live: CLOSE_ONLY open={} fds={}",
            status.is_open(),
            std::fs::read_dir("/dev/fd")
                .map(|entries| entries.count())
                .unwrap_or(0)
        );
        std::process::exit(0);
    }

    let panes = ["general", "media", "memory"];
    for (appearance, dark) in [("light", false), ("dark", true)] {
        settings_window::qa_set_appearance(dark);
        settings_window::qa_spin(0.6);
        for (index, pane) in panes.iter().enumerate() {
            settings_window::qa_select_pane(index);
            settings_window::qa_spin(0.2);
            for (size, width, height) in [("720x500", 720.0, 500.0), ("1100x760", 1100.0, 760.0)] {
                settings_window::qa_resize(width, height);
                settings_window::qa_spin(0.12);
                eprintln!(
                    "settings_window_qa_live: resize {}x{} -> {:?}",
                    width,
                    height,
                    settings_window::qa_frame()
                );
                settings_window::qa_scroll(false);
                settings_window::qa_spin(0.06);
                let top = dir.join(format!("{appearance}-{pane}-top-{size}.png"));
                assert!(capture(&top.to_string_lossy()), "capture {top:?}");
                settings_window::qa_scroll(true);
                settings_window::qa_spin(0.06);
                let bottom = dir.join(format!("{appearance}-{pane}-bottom-{size}.png"));
                assert!(capture(&bottom.to_string_lossy()), "capture {bottom:?}");
            }
        }
    }

    // Focus-ring proof states (focus ink token, 2 pt / 1.5 pt, no native blue ring).
    settings_window::qa_set_appearance(false);
    settings_window::qa_resize(720.0, 500.0);
    settings_window::qa_select_pane(0);
    settings_window::qa_spin(0.1);
    settings_window::qa_focus("switch");
    let _captured = capture(&dir.join("light-focus-switch-720.png").to_string_lossy());
    settings_window::qa_focus("preview");
    let _captured = capture(&dir.join("light-focus-preview-720.png").to_string_lossy());
    settings_window::qa_select_pane(2);
    settings_window::qa_spin(0.1);
    settings_window::qa_focus("primary");
    let _captured = capture(
        &dir.join("light-focus-primary-memory-720.png")
            .to_string_lossy(),
    );

    let fds_before = std::fs::read_dir("/dev/fd")
        .map(|entries| entries.count())
        .unwrap_or(0);
    settings_window::close_active();
    settings_window::qa_spin(0.5);
    let fds_after = std::fs::read_dir("/dev/fd")
        .map(|entries| entries.count())
        .unwrap_or(0);
    eprintln!(
        "settings_window_qa_live: DONE open={} fds_before={fds_before} fds_after={fds_after}",
        status.is_open()
    );
    std::process::exit(0);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
