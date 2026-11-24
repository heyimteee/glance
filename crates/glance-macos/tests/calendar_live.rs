//! Safe live macOS EventKit tests.
//!
//! Uses `harness = false` to run on the macOS main thread while strictly guaranteeing
//! zero `EKEventStore` instantiation, zero TCC modal prompts, and zero `SIGABRT`
//! crashes in unbundled test binaries without Info.plist usage descriptions.

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::{Arc, Mutex};

    use glance_core::calendar::CalendarAuthStatus;
    use glance_core::platform::PlatformEvent;
    use glance_macos::calendar::{
        LazyEventKitAdapter, combine_auth_statuses, current_authorization_status,
        has_calendar_usage_description, has_reminders_usage_description,
    };
    use objc2_event_kit::EKAuthorizationStatus;

    // 0. Pure status combination mapping handles all macOS 14+ EKAuthorizationStatus pairs.
    assert_eq!(
        combine_auth_statuses(
            EKAuthorizationStatus::FullAccess,
            EKAuthorizationStatus::Denied
        ),
        CalendarAuthStatus::Authorized
    );
    assert_eq!(
        combine_auth_statuses(
            EKAuthorizationStatus::Denied,
            EKAuthorizationStatus::FullAccess
        ),
        CalendarAuthStatus::Authorized
    );
    assert_eq!(
        combine_auth_statuses(
            EKAuthorizationStatus::NotDetermined,
            EKAuthorizationStatus::Denied
        ),
        CalendarAuthStatus::NotDetermined
    );
    assert_eq!(
        combine_auth_statuses(
            EKAuthorizationStatus::Denied,
            EKAuthorizationStatus::Restricted
        ),
        CalendarAuthStatus::Denied
    );
    assert_eq!(
        combine_auth_statuses(
            EKAuthorizationStatus::WriteOnly,
            EKAuthorizationStatus::Denied
        ),
        CalendarAuthStatus::Denied
    );

    // 1. Static authorization check never instantiates EKEventStore or crashes.
    let status = current_authorization_status();
    assert!(
        matches!(
            status,
            CalendarAuthStatus::NotDetermined
                | CalendarAuthStatus::Authorized
                | CalendarAuthStatus::Denied
        ),
        "unexpected live EventKit authorization status: {status:?}"
    );

    // 2. Unbundled cargo test binary lacks Info.plist privacy keys; guard detects this safely.
    let has_cal_plist = has_calendar_usage_description();
    let has_rem_plist = has_reminders_usage_description();
    assert!(
        !has_cal_plist && !has_rem_plist,
        "unbundled cargo test binary should report missing Info.plist usage keys"
    );

    // 3. LazyEventKitAdapter starts completely dormant (zero store, zero thread, zero observer).
    let events: Arc<Mutex<Vec<PlatformEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let mut adapter = LazyEventKitAdapter::new(Arc::new(move |ev| {
        if let Ok(mut guard) = sink_events.lock() {
            guard.push(ev);
        }
    }));
    assert!(
        !adapter.is_store_initialized(),
        "new LazyEventKitAdapter must not instantiate EKEventStore eagerly"
    );

    // 4. Requesting access without Info.plist usage keys must NOT call TCC prompt or SIGABRT;
    //    it safely reports Denied while keeping EKEventStore uninitialized.
    adapter.request_access();
    assert!(
        !adapter.is_store_initialized(),
        "missing Info.plist keys must keep EKEventStore uninitialized"
    );
    {
        let recorded = events.lock().expect("events lock");
        assert_eq!(
            recorded.as_slice(),
            &[PlatformEvent::CalendarAuthChanged(
                CalendarAuthStatus::Denied
            )]
        );
    }

    // 5. If OS status is not already Authorized, init() reports static status without starting
    //    a store/worker thread.
    if status != CalendarAuthStatus::Authorized {
        events.lock().expect("events lock").clear();
        adapter.init();
        assert!(
            !adapter.is_store_initialized(),
            "init() must not instantiate EKEventStore when status is {status:?}"
        );
        let recorded = events.lock().expect("events lock");
        assert_eq!(
            recorded.as_slice(),
            &[PlatformEvent::CalendarAuthChanged(status)]
        );
    }

    // 6. Calling set_reminder_completed while dormant safely emits rollback event without starting store.
    events.lock().expect("events lock").clear();
    adapter.set_reminder_completed("rem-dormant".into(), true);
    assert!(!adapter.is_store_initialized());
    {
        let recorded = events.lock().expect("events lock");
        assert_eq!(
            recorded.as_slice(),
            &[PlatformEvent::CalendarReminderSaveFailed {
                id: "rem-dormant".into(),
                reverted_completed: false,
            }]
        );
    }

    // 7. Shutdown and drop are idempotent and leak-free.
    adapter.shutdown();
    assert!(!adapter.is_store_initialized());
    drop(adapter);

    eprintln!(
        "calendar_live OK: status={status:?}, has_cal_plist={has_cal_plist}, has_rem_plist={has_rem_plist}"
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
