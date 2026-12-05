//! Opt-in live macOS proof for the Shelf's native Space Quick Look panel (`QLPreviewPanel`).
//!
//! Run with `GLANCE_LIVE_QUICKLOOK=1` on a logged-in GUI session:
//!
//! ```text
//! GLANCE_LIVE_QUICKLOOK=1 cargo test -p glance-macos --test quicklook_live -- --nocapture
//! ```
//!
//! The default suite never opens the panel. The live run emulates the Shelf's explicit keyboard
//! mode with a key-capable nonactivating panel, then:
//! - previews a security-scoped file through its resolved URL and holds the scope while open;
//! - previews a text snippet through a private, bounded temporary `.txt`, removed on close;
//! - closes both through the Quick Look delegate's native Space/Escape path (`CGEvent` posted to
//!   this process, exactly the key events AppKit routes while the panel is key);
//! - proves the previous frontmost app never changes, the Shelf panel is key again after close,
//!   the cursor is untouched and the pasteboard is never written;
//! - proves the controller is gone after close (`close_preview()` is a no-op).
//!
//! An RAII guard closes the panel on panic. The test never writes the pasteboard.

// REG-046: see docs/regressions.md
#[cfg(target_os = "macos")]
fn main() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use glance_core::shelf::ShelfEntry;
    use glance_macos::quicklook::{close_preview, preview_shelf_entries, preview_state};
    use glance_macos::shelf::create_security_scoped_bookmark;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
        NSPasteboard, NSRunningApplication, NSWindowStyleMask, NSWorkspace,
    };
    use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize};

    const SPACE_KEY: u16 = 49;
    const ESCAPE_KEY: u16 = 53;

    define_class!(
        /// Stand-in for the Shelf's nonactivating `NSPanel` in `KeyPolicy::Explicit` mode.
        #[unsafe(super(objc2_app_kit::NSPanel))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceQuickLookLiveShelfPanel"]
        struct LiveShelfPanel;

        impl LiveShelfPanel {
            #[unsafe(method(canBecomeKeyWindow))]
            fn can_become_key_window(&self) -> bool {
                true
            }
        }
    );

    if std::env::var_os("GLANCE_LIVE_QUICKLOOK").is_none() {
        println!(
            "quicklook_live: skipped (set GLANCE_LIVE_QUICKLOOK=1 on a logged-in GUI session)"
        );
        return;
    }

    let mtm = MainThreadMarker::new().expect("quicklook_live must run on the macOS main thread");
    let app = NSApplication::sharedApplication(mtm);
    if !app.setActivationPolicy(NSApplicationActivationPolicy::Accessory) {
        eprintln!("quicklook_live: accessory activation policy was not applied");
    }
    // A CLI test binary has not run AppKit's launch sequence; key-window admission is only
    // reliable after it.
    app.finishLaunching();

    /// Drains AppKit's event queue exactly as `NSApplication.run` would, without taking over the
    /// test thread. Posted `CGEvent`s and resign-key notifications are delivered from here.
    fn spin(app: &NSApplication, seconds: f64) {
        let deadline = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < deadline {
            let until = NSDate::dateWithTimeIntervalSinceNow(0.01);
            if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                // SAFETY: `NSDefaultRunLoopMode` is a static Foundation string constant.
                unsafe { NSDefaultRunLoopMode },
                true,
            ) {
                app.sendEvent(&event);
            }
        }
    }

    fn wait_until(
        app: &NSApplication,
        label: &str,
        timeout: Duration,
        mut predicate: impl FnMut() -> bool,
    ) {
        let start = Instant::now();
        while !predicate() {
            assert!(
                start.elapsed() < timeout,
                "{label} timed out after {timeout:?}"
            );
            spin(app, 0.02);
        }
    }

    fn frontmost_pid() -> Option<i32> {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app: objc2::rc::Retained<NSRunningApplication>| app.processIdentifier())
    }

    /// Waits for a quiet desktop (cursor and frontmost app stable) so the exact cursor/focus
    /// guard measures Glance, not the person using the Mac. Bounded and read-only.
    fn wait_for_quiet(app: &NSApplication, timeout: Duration) -> bool {
        let start = Instant::now();
        let mut last_cursor = NSEvent::mouseLocation();
        let mut last_front = frontmost_pid();
        let mut stable_since = Instant::now();
        while stable_since.elapsed() < Duration::from_millis(1500) {
            if start.elapsed() >= timeout {
                return false;
            }
            spin(app, 0.1);
            let cursor = NSEvent::mouseLocation();
            let front = frontmost_pid();
            if (cursor.x, cursor.y) != (last_cursor.x, last_cursor.y) || front != last_front {
                last_cursor = cursor;
                last_front = front;
                stable_since = Instant::now();
            }
        }
        true
    }

    fn post_key(key_code: u16) {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
        let down = CGEvent::new_keyboard_event(source.as_deref(), key_code, true)
            .expect("create key-down CGEvent");
        let up = CGEvent::new_keyboard_event(source.as_deref(), key_code, false)
            .expect("create key-up CGEvent");
        let pid = std::process::id() as i32;
        CGEvent::post_to_pid(pid, Some(&down));
        CGEvent::post_to_pid(pid, Some(&up));
    }

    // The Shelf's explicit keyboard mode: a key-capable, nonactivating panel that leaves the
    // previous app frontmost.
    let rect = NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(420.0, 120.0));
    // SAFETY: AppKit's main thread; the allocated subclass gets a valid content rect, borderless
    // nonactivating style, and buffered backing store.
    let shelf_panel: objc2::rc::Retained<LiveShelfPanel> = unsafe {
        let allocated = mtm.alloc();
        msg_send![
            allocated,
            initWithContentRect: rect,
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    let shelf_obj: &AnyObject = &shelf_panel;
    // SAFETY: `shelf_obj` is the live main-thread panel created above.
    unsafe {
        let _: () = msg_send![shelf_obj, setFloatingPanel: true];
        let _: () = msg_send![shelf_obj, setHidesOnDeactivate: false];
        let _: () = msg_send![shelf_obj, setBecomesKeyOnlyIfNeeded: false];
        let _: () = msg_send![shelf_obj, orderFrontRegardless];
        let _: () = msg_send![shelf_obj, makeKeyWindow];
    }
    let shelf_key = |panel: &AnyObject| -> bool {
        // SAFETY: the live nonactivating panel is on the main thread.
        unsafe { msg_send![panel, isKeyWindow] }
    };
    assert!(
        shelf_key(shelf_obj),
        "the live Shelf stand-in must become key without activating"
    );

    struct PanelGuard {
        shelf: objc2::rc::Retained<LiveShelfPanel>,
    }
    impl Drop for PanelGuard {
        fn drop(&mut self) {
            if !close_preview() {
                eprintln!("quicklook_live: no preview was open during panel cleanup");
            }
            let shelf: &AnyObject = &self.shelf;
            // SAFETY: the live panel is on the main thread.
            unsafe {
                let _: () = msg_send![shelf, orderOut: Option::<&AnyObject>::None];
            }
        }
    }
    let panel_guard = PanelGuard {
        shelf: shelf_panel.clone(),
    };

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "glance-quicklook-live-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            fs::create_dir_all(&dir).expect("create live Quick Look temp dir");
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("quicklook_live: failed to remove temp dir: {err}");
            }
        }
    }

    let temp = TempDir::new();
    let file_path = temp.0.join("GlanceQuickLook.pdf");
    fs::write(&file_path, b"%PDF-1.4\n% Quick Look live test\n").expect("write live file");
    let bookmark = create_security_scoped_bookmark(&file_path).expect("live bookmark");
    let file_entry = ShelfEntry::from_path_with_meta(
        &file_path,
        fs::metadata(&file_path).expect("file metadata").len(),
        false,
        Some(&bookmark),
    );

    let quiet = wait_for_quiet(&app, Duration::from_secs(10));
    let pasteboard_change_count = NSPasteboard::generalPasteboard().changeCount();
    let cursor_before = NSEvent::mouseLocation();
    let cursor = (cursor_before.x, cursor_before.y);
    let previous_pid = frontmost_pid();
    assert_ne!(
        previous_pid,
        Some(std::process::id() as i32),
        "the live harness must start with another app frontmost"
    );

    // 1. Security-scoped file through its resolved URL.
    let file_closes = Arc::new(Mutex::new(Vec::new()));
    let file_closes_sink = Arc::clone(&file_closes);
    assert!(
        preview_shelf_entries(
            std::slice::from_ref(&file_entry),
            Box::new(move |resume_keys| {
                if let Ok(mut guard) = file_closes_sink.lock() {
                    guard.push(resume_keys);
                }
            })
        ),
        "the native Quick Look file preview must open"
    );
    wait_until(&app, "file preview key", Duration::from_secs(5), || {
        preview_state().open && preview_state().focused
    });
    wait_until(&app, "file preview item", Duration::from_secs(5), || {
        preview_state().current_item_url.is_some()
    });
    let file_state = preview_state();
    assert_eq!(
        file_state.item_urls.len(),
        1,
        "a one-entry selection previews exactly one item"
    );
    assert!(
        file_state
            .item_urls
            .first()
            .is_some_and(|url| url.ends_with("/GlanceQuickLook.pdf")),
        "Quick Look must preview the selected file URL, got {:?}",
        file_state.item_urls
    );
    assert!(
        file_state
            .current_item_url
            .as_deref()
            .is_some_and(|url| url.ends_with("/GlanceQuickLook.pdf")),
        "Quick Look must actually load the selected file item, got {:?}",
        file_state.current_item_url
    );
    assert!(
        file_state.security_scoped,
        "a bookmarked Shelf file must hold security-scoped access while the panel is open"
    );
    assert!(
        file_state.temp_paths.is_empty(),
        "a file preview needs no temp file"
    );
    if quiet {
        assert_eq!(
            frontmost_pid(),
            previous_pid,
            "Quick Look must never activate Glance or displace the previous app"
        );
    }
    post_key(SPACE_KEY);
    wait_until(&app, "file preview close", Duration::from_secs(5), || {
        !preview_state().open
    });
    assert_eq!(
        *file_closes.lock().expect("file close log"),
        vec![true],
        "a native Space close must resume the Shelf keys exactly once"
    );
    let closed = preview_state();
    assert!(!closed.open);
    assert!(
        !closed.security_scoped,
        "the security scope must be released"
    );
    assert!(
        !close_preview(),
        "no controller may survive a native Space close"
    );
    // The app's callback makes the core emit `RequestOverlayKeys`; emulate that explicit
    // re-request on the live Shelf stand-in.
    // SAFETY: `shelf_obj` is the live main-thread panel.
    unsafe {
        let _: () = msg_send![shelf_obj, makeKeyWindow];
    }
    wait_until(
        &app,
        "file Shelf key restore",
        Duration::from_secs(5),
        || shelf_key(shelf_obj),
    );
    if quiet {
        assert_eq!(
            frontmost_pid(),
            previous_pid,
            "closing Quick Look must leave the previous app frontmost"
        );
    }
    let cursor_after = NSEvent::mouseLocation();
    let cursor_unchanged = (cursor_after.x, cursor_after.y) == cursor;
    let pasteboard_unchanged =
        NSPasteboard::generalPasteboard().changeCount() == pasteboard_change_count;
    if quiet {
        assert!(cursor_unchanged, "Quick Look must never move the cursor");
        assert!(
            pasteboard_unchanged,
            "Quick Look must not write the general pasteboard"
        );
    }

    // 2. A mixed multi-selection previews every item in one panel: the file keeps its
    //    security-scoped access while each text gets its own private, bounded temp `.txt`,
    //    and every temp file is removed when the panel closes.
    let text_a = "Glance Shelf Quick Look A\nsecond line with unicode: ✓";
    let text_b = "Glance Shelf Quick Look B\nsecond line with unicode: ✳";
    let selection = [
        file_entry.clone(),
        ShelfEntry::text(text_a).expect("valid text entry A"),
        ShelfEntry::text(text_b).expect("valid text entry B"),
    ];
    let text_closes = Arc::new(Mutex::new(Vec::new()));
    let text_closes_sink = Arc::clone(&text_closes);
    assert!(
        preview_shelf_entries(
            &selection,
            Box::new(move |resume_keys| {
                if let Ok(mut guard) = text_closes_sink.lock() {
                    guard.push(resume_keys);
                }
            })
        ),
        "the native Quick Look multi-selection preview must open"
    );
    wait_until(&app, "text preview key", Duration::from_secs(5), || {
        preview_state().open && preview_state().focused
    });
    wait_until(&app, "text preview item", Duration::from_secs(5), || {
        preview_state().current_item_url.is_some()
    });
    let text_state = preview_state();
    assert_eq!(
        text_state.item_urls.len(),
        3,
        "Quick Look must preview every selected entry"
    );
    assert!(
        text_state
            .item_urls
            .first()
            .is_some_and(|url| url.ends_with("/GlanceQuickLook.pdf")),
        "the preview keeps selection order, got {:?}",
        text_state.item_urls
    );
    assert!(
        text_state
            .current_item_url
            .as_deref()
            .is_some_and(|url| url.ends_with("/GlanceQuickLook.pdf")),
        "Quick Look must load the first selected item, got {:?}",
        text_state.current_item_url
    );
    assert!(
        text_state.security_scoped,
        "the selected bookmarked file must hold security-scoped access while open"
    );
    let temp_paths = text_state.temp_paths.clone();
    assert_eq!(
        temp_paths.len(),
        2,
        "each selected text snippet needs its own temp file"
    );
    for (temp_path, expected) in temp_paths.iter().zip([text_a, text_b]) {
        assert!(
            temp_path.extension().is_some_and(|ext| ext == "txt"),
            "the text preview file must be a .txt"
        );
        assert!(
            temp_path.exists(),
            "the temp text file must exist while open"
        );
        assert_eq!(
            fs::read_to_string(temp_path).expect("read temp text"),
            expected,
            "each temp file must contain its exact snippet"
        );
        assert_eq!(
            fs::metadata(temp_path)
                .expect("temp metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "each temporary snippet must be private"
        );
        assert!(
            fs::metadata(temp_path).expect("temp metadata").len() <= 64 * 1024,
            "each temporary snippet must stay bounded"
        );
    }
    post_key(ESCAPE_KEY);
    wait_until(&app, "text preview close", Duration::from_secs(5), || {
        !preview_state().open
    });
    for temp_path in &temp_paths {
        assert!(
            !temp_path.exists(),
            "every temporary .txt must be removed after close"
        );
    }
    assert_eq!(
        *text_closes.lock().expect("text close log"),
        vec![true],
        "a native Escape close must resume the Shelf keys exactly once"
    );
    assert!(!preview_state().security_scoped);
    assert!(
        !close_preview(),
        "no controller may survive a native Escape close"
    );
    // SAFETY: `shelf_obj` is the live main-thread panel.
    unsafe {
        let _: () = msg_send![shelf_obj, makeKeyWindow];
    }
    wait_until(
        &app,
        "text Shelf key restore",
        Duration::from_secs(5),
        || shelf_key(shelf_obj),
    );
    if quiet {
        assert_eq!(
            frontmost_pid(),
            previous_pid,
            "closing Quick Look must leave the previous app frontmost"
        );
    }
    let cursor_after = NSEvent::mouseLocation();
    let final_cursor_unchanged = (cursor_after.x, cursor_after.y) == cursor;
    let final_pasteboard_unchanged =
        NSPasteboard::generalPasteboard().changeCount() == pasteboard_change_count;
    if quiet {
        assert!(
            final_cursor_unchanged,
            "Quick Look must never move the cursor"
        );
        assert!(
            final_pasteboard_unchanged,
            "Quick Look must not write the general pasteboard"
        );
        assert_eq!(
            frontmost_pid(),
            previous_pid,
            "closing Quick Look must leave the previous app frontmost"
        );
    }

    // 3. Partial failure: the first entry creates a private temp `.txt`, then a later entry
    //    cannot produce a preview URL. The open must fail without a panel and must clean up
    //    every item already created (temp file removed, security scope released).
    let preview_temp_prefix = format!("glance-shelf-preview-{}-", std::process::id());
    let list_preview_temps = || -> std::collections::BTreeSet<PathBuf> {
        fs::read_dir(std::env::temp_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&preview_temp_prefix))
            })
            .collect()
    };
    let temps_before_partial = list_preview_temps();
    let oversized = ShelfEntry::Text(glance_core::shelf::ShelfText {
        id: String::from("oversized-preview-test"),
        display_name: String::from("Oversized"),
        text: "x".repeat(glance_core::shelf::SHELF_TEXT_MAX_BYTES + 1),
        char_count: 0,
        added_epoch_secs: 0,
    });
    let partial_selection = [
        ShelfEntry::text("partial failure first item").expect("valid text entry"),
        oversized,
    ];
    assert!(
        !preview_shelf_entries(&partial_selection, Box::new(|_resume_keys| {})),
        "a selection with an unusable later entry must not open a partial preview"
    );
    assert!(
        !preview_state().open,
        "a failed open must not leave a live controller"
    );
    assert_eq!(
        list_preview_temps(),
        temps_before_partial,
        "every already-created PreviewItem temp file must be removed when a later entry fails"
    );
    assert!(
        !close_preview(),
        "a failed open leaves nothing for close_preview to release"
    );

    let frontmost_unchanged = frontmost_pid() == previous_pid;
    drop(panel_guard);
    eprintln!(
        "quicklook_live OK: file_scope_held=true selection_items=3 text_temps=2 \
         text_temp_private=true text_temps_removed=true space_close=true escape_close=true \
         shelf_key_restored=true quiet={quiet} cursor_unchanged={} \
         pasteboard_unchanged={} frontmost_unchanged={frontmost_unchanged}",
        cursor_unchanged && final_cursor_unchanged,
        pasteboard_unchanged && final_pasteboard_unchanged,
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
