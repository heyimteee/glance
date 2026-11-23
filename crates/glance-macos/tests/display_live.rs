//! Live macOS display & hardware notch geometry tests.
//!
//! Uses `harness = false` so the test executes on the real macOS main thread,
//! allowing direct verification of `NSScreen`, `ColorSync` UUID resolution, and
//! `NSApplicationDidChangeScreenParametersNotification` observer teardown.

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::display::NotchGeometry;
    use glance_macos::display::{
        DisplayObserver, connected_displays, display_uuid, main_display_id, primary_notch_geometry,
    };
    use objc2::MainThreadMarker;

    let mtm = MainThreadMarker::new().expect("display_live test must run on macOS main thread");

    // 1. ColorSync UUID resolution succeeds for active main display and returns None (no panic) for invalid ID.
    let main_id = main_display_id();
    assert_ne!(main_id, 0, "expected active CGMainDisplayID");
    let uuid = display_uuid(main_id).expect("main display must resolve a ColorSync UUID");
    assert!(!uuid.is_empty(), "UUID must not be empty");
    assert!(
        uuid.contains('-'),
        "expected standard hyphenated CFUUID string, got {uuid:?}"
    );
    assert_eq!(
        display_uuid(0),
        None,
        "invalid display ID 0 must return None instead of panicking"
    );

    // 2. NSScreen enumeration returns valid display geometry & positive notch dimensions.
    let displays = connected_displays(mtm);
    assert!(
        !displays.is_empty(),
        "expected at least one connected NSScreen on macOS"
    );
    let primary = displays
        .iter()
        .find(|d| d.is_primary)
        .expect("expected a primary display");
    assert!(primary.frame.width > 0.0 && primary.frame.height > 0.0);
    assert!(primary.scale >= 1.0);
    assert!(!primary.uuid.is_empty());

    let notch = primary_notch_geometry(mtm);
    assert_eq!(notch, NotchGeometry::from_display(primary));
    assert!(
        notch.width >= 120.0,
        "notch width too small: {}",
        notch.width
    );
    assert!(
        notch.height >= 20.0,
        "notch height too small: {}",
        notch.height
    );

    // 3. Screen-parameter observer registers and tears down cleanly without leaks or panics.
    let observer = DisplayObserver::new(mtm, |_updated| {});
    drop(observer);

    eprintln!(
        "display_live OK: {} display(s), primary={} ({}x{} @{}x, safe_top={}, hardware_notch={}, notch={}x{})",
        displays.len(),
        primary.uuid,
        primary.frame.width,
        primary.frame.height,
        primary.scale,
        primary.safe_area_top,
        notch.has_hardware_notch,
        notch.width,
        notch.height,
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
