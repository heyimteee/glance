//! Live macOS Lazy AirDrop & Quick Share integration test (main thread, `harness = false`).
//!
//! Verifies without triggering any interactive UI sheet:
//! 1. `LazyShareController` starts strictly dormant (zero AppKit sharing queries at creation).
//! 2. Lazy `NSSharingService::sharingServiceNamed(NSSharingServiceNameSendViaAirDrop)` lookup
//!    and `canPerformWithItems` against a real security-scoped file URL.
//! 3. `GlanceSharingDelegate` Objective-C class registration, `NSSharingServiceDelegate` &
//!    `NSSharingServicePickerDelegate` protocol conformance, weak delegate attachment, and
//!    unconditional RAII cleanup (detaching delegates & releasing security-scoped access).
//! 4. Missing-file share invocation fails fast with `PlatformEvent::ShareFailed` and leaves
//!    zero lingering active sessions or handles.

// REG-114, REG-130: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use glance_core::platform::PlatformEvent;
    use glance_core::share::{ShareFileSpec, ShareTarget};
    use glance_core::shelf::encode_base64;
    use glance_macos::airdrop::{
        anchor_rect_in_view, create_lazy_share_controller, is_user_cancelled_error,
        probe_airdrop_service_title, verify_airdrop_delegate_and_raii_cleanup,
    };
    use glance_macos::shelf::create_security_scoped_bookmark;

    // 0. Pure centered-host geometry: the host center matches the display center, including
    //    a secondary display's desktop offset.
    let (hx, hy) = glance_macos::window::centered_origin((0.0, 0.0, 1512.0, 982.0), (1.0, 1.0));
    assert!((hx - 755.5).abs() < 0.01 && (hy - 490.5).abs() < 0.01);
    let (sx, sy) = glance_macos::window::centered_origin((1512.0, 0.0, 2560.0, 1440.0), (1.0, 1.0));
    assert!((sx - 2791.5).abs() < 0.01 && (sy - 719.5).abs() < 0.01);

    // 1. Pure error classification & view-coordinate anchor conversion.
    assert!(is_user_cancelled_error("NSCocoaErrorDomain", 3072));
    assert!(is_user_cancelled_error("NSOSStatusErrorDomain", -128));
    assert!(!is_user_cancelled_error("NSCocoaErrorDomain", 260));
    assert!(!is_user_cancelled_error("CustomDomain", 3072));

    let (x, y, _w, _h, flipped_edge_is_max_y) =
        anchor_rect_in_view(Some((120.0, 40.0)), (640.0, 190.0), false);
    assert!((x - 120.0).abs() < 0.01);
    assert!((y - 150.0).abs() < 0.01);
    assert!(!flipped_edge_is_max_y);

    let (fx, fy, _fw, _fh, flipped_edge) =
        anchor_rect_in_view(Some((120.0, 40.0)), (640.0, 190.0), true);
    assert!((fx - 120.0).abs() < 0.01);
    assert!((fy - 40.0).abs() < 0.01);
    assert!(flipped_edge);

    // Prepare a real temporary file + security-scoped bookmark.
    let tmp_dir = std::env::temp_dir().join(format!("glance-airdrop-live-{}", std::process::id()));
    drop(fs::remove_dir_all(&tmp_dir));
    fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let file_path = tmp_dir.join("GlanceAirDropLive.txt");
    fs::write(&file_path, b"Glance lazy AirDrop live verification\n").expect("write temp file");
    let bm_bytes =
        create_security_scoped_bookmark(&file_path).expect("create security-scoped bookmark");
    let bm_b64 = encode_base64(&bm_bytes);

    // 2. LazyShareController starts completely dormant (zero active sessions).
    let events: Arc<Mutex<Vec<PlatformEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let cb_events = Arc::clone(&events);
    let mut controller = create_lazy_share_controller(Arc::new(move |ev| {
        if let Ok(mut guard) = cb_events.lock() {
            guard.push(ev);
        }
    }))
    .expect("airdrop_live must run on macOS main thread");
    assert!(!controller.has_active_session());
    assert_eq!(controller.active_scoped_guard_count(), 0);

    // 3. Lazy NSSharingService::sharingServiceNamed(NSSharingServiceNameSendViaAirDrop) lookup.
    let title = probe_airdrop_service_title()
        .expect("macOS must resolve NSSharingServiceNameSendViaAirDrop");
    assert!(
        !title.is_empty(),
        "resolved AirDrop NSSharingService title must be non-empty"
    );

    // 4. Delegate ObjC class registration, protocol conformance, weak attachment, and RAII cleanup
    //    (strictly WITHOUT calling performWithItems / showRelativeToRect -> zero UI sheets).
    let diag = verify_airdrop_delegate_and_raii_cleanup(&file_path, Some(&bm_b64))
        .expect("delegate registration + RAII cleanup probe must succeed");
    assert!(diag.service_delegate_attached);
    assert!(diag.picker_delegate_attached);
    assert!(diag.can_perform_airdrop);
    assert!(
        diag.picker_cancel_callback_emitted,
        "ObjC sharingServicePicker:didChooseSharingService:nil must emit ShareCancelled and clear state"
    );
    assert!(
        diag.service_complete_callback_emitted,
        "ObjC sharingService:didShareItems: must emit ShareCompleted and clear state"
    );
    assert_eq!(
        diag.remaining_scoped_guards, 0,
        "all security-scoped access guards must be released unconditionally on teardown"
    );
    assert!(
        diag.host_centered,
        "the lazy AirDrop host must be centered on the active display"
    );
    assert!(
        diag.source_window_is_host,
        "direct AirDrop must source its sheet from the centered host window"
    );
    assert!(
        diag.picker_source_is_anchor,
        "the Share picker must keep its source window anchored to the notch overlay"
    );
    assert!(
        diag.host_session_cleared,
        "the share session (and its host reference) must be gone after teardown"
    );
    assert!(
        diag.host_off_screen,
        "the centered AirDrop host must leave the screen with the share session"
    );

    // 5. Invoking share_items on a missing file fails fast via ShareFailed and leaks zero state.
    let missing = tmp_dir.join("does-not-exist.pdf");
    controller.share_items(
        77,
        ShareTarget::AirDrop,
        &[ShareFileSpec {
            path: PathBuf::from(&missing),
            bookmark_b64: None,
        }],
        None,
        None,
    );
    assert!(
        !controller.has_active_session(),
        "failed share must never leave a lingering active session"
    );
    assert_eq!(controller.active_scoped_guard_count(), 0);
    {
        let log = events.lock().expect("events lock");
        assert!(
            log.iter()
                .any(|e| matches!(e, PlatformEvent::ShareFailed { session_id: 77, .. })),
            "missing file share must emit PlatformEvent::ShareFailed, got {log:?}"
        );
    }

    // 6. Invoking SystemShare without a live anchor NSWindow also fails cleanly without sticking.
    events.lock().expect("events lock").clear();
    controller.share_items(
        78,
        ShareTarget::SystemShare,
        &[ShareFileSpec {
            path: file_path.clone(),
            bookmark_b64: Some(bm_b64),
        }],
        None,
        None,
    );
    assert!(!controller.has_active_session());
    assert_eq!(controller.active_scoped_guard_count(), 0);
    {
        let log = events.lock().expect("events lock");
        assert!(
            log.iter()
                .any(|e| matches!(e, PlatformEvent::ShareFailed { session_id: 78, .. })),
            "SystemShare with no anchor window must emit ShareFailed and release guards, got {log:?}"
        );
    }

    // Drop exercises final RAII teardown cleanly.
    drop(controller);

    if let Err(err) = fs::remove_dir_all(&tmp_dir) {
        eprintln!("airdrop_live cleanup {}: {err}", tmp_dir.display());
    }
    eprintln!(
        "airdrop_live OK: service={title:?}, can_perform={}, delegates_ok=true, guards_after_drop=0",
        diag.can_perform_airdrop
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
