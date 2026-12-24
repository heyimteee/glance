//! Main-thread macOS check for the native AppKit backend's system appearance and token restyle.
//!
//! Runs as a `harness = false` binary so `MainThreadMarker` is available (Rust test harness
//! threads are not the main thread). No window is ordered on screen.

#[cfg(target_os = "macos")]
fn run() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    use glance_core::settings::SettingsModel;
    use glance_design::geometry::Size;
    use glance_design::motion::MotionContext;
    use glance_design::tokens::ThemeMode;
    use glance_ui_native::backend::{UiBackend, theme_from_appearance_name};
    use glance_ui_native::macos::AppKitBackend;
    use glance_ui_native::settings_host::NativeSettingsHost;

    let mtm = MainThreadMarker::new().expect("appkit_appearance_live must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let expected = theme_from_appearance_name(&app.effectiveAppearance().name().to_string());

    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let viewport = Size::new(720.0, 620.0);
    let backend = AppKitBackend::new(mtm);
    assert_eq!(
        backend.theme(),
        expected,
        "AppKitBackend::new must follow the system effective appearance"
    );

    let mut host = NativeSettingsHost::build(backend, viewport, &model, &motion);
    assert!(host.invariants().is_empty(), "{:?}", host.invariants());
    assert!(host.backend().root_view().is_some());

    let other = match expected {
        ThemeMode::Dark => ThemeMode::Light,
        ThemeMode::Light => ThemeMode::Dark,
    };
    assert!(
        host.backend_mut().set_theme(other),
        "switching appearance must restyle mounted handles"
    );
    assert_eq!(host.backend().theme(), other);
    let tree = host.last_tree().expect("mounted tree").clone();
    assert_eq!(host.backend().verify_handles(&tree), Vec::new());
    assert_eq!(host.backend().handle_count(), tree.nodes.len());
    assert!(host.invariants().is_empty(), "{:?}", host.invariants());

    assert!(
        host.backend_mut().refresh_appearance(),
        "refresh_appearance must restore the system appearance"
    );
    assert_eq!(host.backend().theme(), expected);
    assert_eq!(host.backend().verify_handles(&tree), Vec::new());

    eprintln!("appkit_appearance_live OK: system={expected:?}");
}

fn main() {
    #[cfg(target_os = "macos")]
    run();
}
