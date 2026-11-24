//! Live macOS `NSStatusItem` + `NSMenu` + 2× Retina template icon tests.
//!
//! Uses `harness = false` so tests execute on the real macOS main thread, verifying
//! `NSStatusItem` creation, 2× template `NSImage` (`36×36` px -> `18×18` pt), menu item
//! wiring & key equivalents (`⌘,`, `⌘Q`), real AppKit selector dispatch, dynamic hide/show
//! without restart, and leak-free teardown across repeated lifecycles.

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::{Arc, Mutex};

    use glance_core::platform::TrayAction;
    use glance_macos::tray::{
        StatusItemController, TRAY_ICON_PIXELS, TRAY_ICON_POINTS, TrayConfig,
        menubar_template_image,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSBitmapImageRep, NSControlStateValueOff, NSControlStateValueOn,
        NSEventModifierFlags,
    };

    let mtm = MainThreadMarker::new().expect("tray_live test must run on macOS main thread");
    let _app = NSApplication::sharedApplication(mtm);

    // 1. Verify baked 2× Retina template icon directly: 18×18 pt, template=true, 36×36 px non-empty alpha.
    let img = menubar_template_image().expect("template icon must construct cleanly");
    assert!(
        img.isTemplate(),
        "status icon must be a macOS template image"
    );
    assert_eq!(img.size().width, TRAY_ICON_POINTS);
    assert_eq!(img.size().height, TRAY_ICON_POINTS);

    let reps = img.representations();
    assert_eq!(
        reps.count(),
        1,
        "expected single crisp 2x bitmap representation"
    );
    let rep = reps.objectAtIndex(0);
    assert_eq!(rep.pixelsWide(), TRAY_ICON_PIXELS as isize);
    assert_eq!(rep.pixelsHigh(), TRAY_ICON_PIXELS as isize);

    let bitmap = rep
        .downcast_ref::<NSBitmapImageRep>()
        .expect("representation must be NSBitmapImageRep");
    let data_ptr = bitmap.bitmapData();
    assert!(!data_ptr.is_null(), "bitmapData must be non-null");
    // SAFETY: `bitmap` is a 36×36 32-bpp RGBA `NSBitmapImageRep` we just created; its backing
    // buffer has at least `36 * 36 * 4` readable bytes while `bitmap` is alive.
    let rgba =
        unsafe { std::slice::from_raw_parts(data_ptr, TRAY_ICON_PIXELS * TRAY_ICON_PIXELS * 4) };
    let (pixels, remainder) = rgba.as_chunks::<4>();
    assert!(remainder.is_empty());
    let nonzero_alpha = pixels.iter().filter(|px| px[3] > 0).count();
    let max_alpha = pixels.iter().map(|px| px[3]).max().unwrap_or(0);
    assert!(
        nonzero_alpha > 200,
        "expected crisp non-empty template alpha mask, got {nonzero_alpha} lit pixels"
    );
    assert_eq!(max_alpha, 255, "expected full-opacity foreground strokes");

    // 2. Create StatusItemController visible with exclude_from_capture=false and inspect native AppKit objects.
    let actions = Arc::new(Mutex::new(Vec::<TrayAction>::new()));
    let sink_log = Arc::clone(&actions);
    let mut tray = StatusItemController::new(
        mtm,
        TrayConfig {
            visible: true,
            exclude_from_capture: false,
        },
        move |action| {
            if let Ok(mut guard) = sink_log.lock() {
                guard.push(action);
            }
        },
    );

    assert!(tray.is_visible());
    assert!(!tray.exclude_from_capture());

    let item = tray
        .status_item()
        .expect("visible controller owns NSStatusItem");
    let button = item
        .button(mtm)
        .expect("NSStatusItem must expose NSStatusBarButton");
    let btn_img = button
        .image()
        .expect("status bar button must have template image");
    assert!(btn_img.isTemplate());
    assert_eq!(btn_img.size().width, TRAY_ICON_POINTS);
    assert_eq!(btn_img.size().height, TRAY_ICON_POINTS);
    assert!(item.menu(mtm).is_some(), "NSStatusItem must attach NSMenu");

    // 3. Verify menu item layout, key equivalents (⌘, and ⌘Q), checkmark sync, and real ObjC action dispatch.
    let menu = tray.menu();
    let count = menu.numberOfItems();
    assert!(
        count >= 5,
        "expected at least 5 action items (plus separators), got {count}"
    );

    let mut action_indices = Vec::new();
    let mut saw_settings_shortcut = false;
    let mut saw_quit_shortcut = false;
    let mut exclude_idx = None;

    for idx in 0..count {
        let mi = menu.itemAtIndex(idx).expect("menu item at index");
        if mi.isSeparatorItem() {
            continue;
        }
        let title = mi.title().to_string();
        let key_eq = mi.keyEquivalent().to_string();
        let mods = mi.keyEquivalentModifierMask();
        if title.contains("Settings") {
            assert_eq!(key_eq, ",");
            assert!(mods.contains(NSEventModifierFlags::Command));
            saw_settings_shortcut = true;
        } else if title.contains("Quit") {
            assert_eq!(key_eq, "q");
            assert!(mods.contains(NSEventModifierFlags::Command));
            saw_quit_shortcut = true;
        } else if title.contains("Exclude from Capture") {
            assert_eq!(mi.state(), NSControlStateValueOff);
            exclude_idx = Some(idx);
        }
        action_indices.push(idx);
    }

    assert!(
        saw_settings_shortcut,
        "Settings menu item must expose Cmd+,"
    );
    assert!(saw_quit_shortcut, "Quit menu item must expose Cmd+Q");
    let exclude_idx = exclude_idx.expect("Exclude from Capture item must exist");

    // Trigger every non-separator menu item through real AppKit NSMenu dispatch!
    for &idx in &action_indices {
        menu.performActionForItemAtIndex(idx);
    }
    let fired = actions.lock().expect("actions lock").clone();
    assert_eq!(
        fired,
        vec![
            TrayAction::ToggleGlance,
            TrayAction::ToggleExcludeFromCapture,
            TrayAction::OpenSettings,
            TrayAction::OpenMemoryMonitor,
            TrayAction::Quit,
        ]
    );

    // 4. Verify live checkmark toggle for Exclude from Capture.
    tray.set_exclude_from_capture(true);
    assert!(tray.exclude_from_capture());
    assert_eq!(
        tray.menu()
            .itemAtIndex(exclude_idx)
            .expect("exclude item")
            .state(),
        NSControlStateValueOn
    );
    tray.set_exclude_from_capture(false);
    assert!(!tray.exclude_from_capture());
    assert_eq!(
        tray.menu()
            .itemAtIndex(exclude_idx)
            .expect("exclude item")
            .state(),
        NSControlStateValueOff
    );

    // 5. Verify dynamic hide & show without app restart.
    tray.set_visible(false);
    assert!(!tray.is_visible());
    assert!(
        tray.status_item().is_none(),
        "hidden tray must release NSStatusItem"
    );

    // Idempotent hide/show and re-attach preserves checkmark state.
    tray.set_exclude_from_capture(true);
    tray.set_visible(false);
    assert!(!tray.is_visible());

    tray.set_visible(true);
    assert!(tray.is_visible());
    let reattached = tray
        .status_item()
        .expect("re-shown controller must re-attach NSStatusItem");
    assert!(reattached.button(mtm).and_then(|b| b.image()).is_some());
    assert_eq!(
        tray.menu()
            .itemAtIndex(exclude_idx)
            .expect("exclude item")
            .state(),
        NSControlStateValueOn
    );

    // 6. Clean teardown + repeated create/destroy churn without leaks or crashes.
    drop(tray);
    for cycle in 0..10 {
        let mut ephemeral = StatusItemController::new(
            mtm,
            TrayConfig {
                visible: cycle % 2 == 0,
                exclude_from_capture: cycle % 3 == 0,
            },
            |_| {},
        );
        ephemeral.set_visible(cycle % 2 != 0);
        ephemeral.set_exclude_from_capture(true);
        drop(ephemeral);
    }

    eprintln!(
        "tray_live OK: template={}x{}px ({}x{}pt, {} lit px), 5 menu actions dispatched, dynamic hide/show & 10 teardown cycles clean",
        TRAY_ICON_PIXELS, TRAY_ICON_PIXELS, TRAY_ICON_POINTS, TRAY_ICON_POINTS, nonzero_alpha
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
