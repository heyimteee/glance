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
        has_calendar_usage_description, has_reminders_usage_description, should_query_entity,
        week_day_bounds,
    };
    use objc2_event_kit::EKAuthorizationStatus;
    use objc2_foundation::{NSCalendar, NSDate, NSString, NSTimeZone};

    // 0a. Week boundaries use NSCalendar day arithmetic across DST, locales and non-local zones.
    let calendar = NSCalendar::currentCalendar();
    let los_angeles = NSTimeZone::timeZoneWithName(&NSString::from_str("America/Los_Angeles"))
        .expect("America/Los_Angeles");
    calendar.setTimeZone(&los_angeles);

    // 2026-03-08 20:00 UTC: the US spring-forward Sunday is 23 hours long.
    let spring_now = NSDate::dateWithTimeIntervalSince1970(1_773_000_000.0);
    let (spring, spring_week_end, spring_midnight) =
        week_day_bounds(&calendar, &los_angeles, &spring_now, 0);
    assert_eq!(spring.len(), 7);
    for pair in spring.windows(2) {
        assert_eq!(pair[0].end_epoch_secs, pair[1].start_epoch_secs);
    }
    assert_eq!(spring[6].end_epoch_secs, spring_week_end);
    let spring_durations: Vec<i64> = spring
        .iter()
        .map(|day| day.end_epoch_secs - day.start_epoch_secs)
        .collect();
    assert!(
        spring_durations.contains(&(23 * 3_600)),
        "expected one 23-hour DST day, got {spring_durations:?}"
    );
    assert!(
        spring_durations
            .iter()
            .all(|&secs| secs == 23 * 3_600 || secs == 24 * 3_600)
    );
    assert!(spring.iter().all(|day| {
        !day.weekday_label.is_empty()
            && !day.date_label.is_empty()
            && day.utc_offset_secs
                == los_angeles.secondsFromGMTForDate(&NSDate::dateWithTimeIntervalSince1970(
                    day.start_epoch_secs as f64,
                )) as i32
    }));
    assert!(spring_midnight > spring_now.timeIntervalSince1970() as i64);

    // 2026-11-01 20:00 UTC: the US fall-back Sunday is 25 hours long.
    let fall_now = NSDate::dateWithTimeIntervalSince1970(1_793_563_200.0);
    let (fall, fall_week_end, _) = week_day_bounds(&calendar, &los_angeles, &fall_now, 0);
    let fall_durations: Vec<i64> = fall
        .iter()
        .map(|day| day.end_epoch_secs - day.start_epoch_secs)
        .collect();
    assert!(
        fall_durations.contains(&(25 * 3_600)),
        "expected one 25-hour DST day, got {fall_durations:?}"
    );
    assert_eq!(fall[6].end_epoch_secs, fall_week_end);
    assert_eq!(
        fall.iter()
            .map(|day| day.end_epoch_secs - day.start_epoch_secs)
            .sum::<i64>(),
        fall_week_end - fall[0].start_epoch_secs
    );

    // UTC+14 has already moved to the next local day while UTC is still on the previous one.
    let kiritimati = NSTimeZone::timeZoneWithName(&NSString::from_str("Pacific/Kiritimati"))
        .expect("Pacific/Kiritimati");
    calendar.setTimeZone(&kiritimati);
    let far_now = NSDate::dateWithTimeIntervalSince1970(1_795_515_300.0);
    let (far, far_end, _) = week_day_bounds(&calendar, &kiritimati, &far_now, 0);
    let (previous, _, _) = week_day_bounds(&calendar, &kiritimati, &far_now, -1);
    let (next, next_end, _) = week_day_bounds(&calendar, &kiritimati, &far_now, 1);
    assert_eq!(far.len(), 7);
    assert!(far.iter().all(|day| day.utc_offset_secs == 14 * 3_600));
    assert!(
        far.iter()
            .any(|day| day.start_epoch_secs <= 1_795_515_300 && 1_795_515_300 < day.end_epoch_secs)
    );
    assert_eq!(far_end - far[0].start_epoch_secs, 7 * 86_400);
    assert_eq!(
        far[0].start_epoch_secs - previous[0].start_epoch_secs,
        7 * 86_400
    );
    assert_eq!(
        next[0].start_epoch_secs - far[0].start_epoch_secs,
        7 * 86_400
    );
    assert_eq!(next[6].end_epoch_secs, next_end);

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

    // 0b. Entity query gate allows FullAccess, or NotDetermined with a trusted grant, and
    //     never allows Denied, Restricted, or WriteOnly even when trusted is true (#179).
    assert!(should_query_entity(
        EKAuthorizationStatus::FullAccess,
        false
    ));
    assert!(should_query_entity(EKAuthorizationStatus::FullAccess, true));
    assert!(!should_query_entity(
        EKAuthorizationStatus::NotDetermined,
        false
    ));
    assert!(should_query_entity(
        EKAuthorizationStatus::NotDetermined,
        true
    ));
    assert!(!should_query_entity(EKAuthorizationStatus::Denied, true));
    assert!(!should_query_entity(
        EKAuthorizationStatus::Restricted,
        true
    ));
    assert!(!should_query_entity(EKAuthorizationStatus::WriteOnly, true));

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
        // Authorization is published only on a real change: the missing-plist request above
        // already reported Denied, so a Denied status here is intentionally silent.
        let expected = if status == CalendarAuthStatus::Denied {
            Vec::new()
        } else {
            vec![PlatformEvent::CalendarAuthChanged(status)]
        };
        assert_eq!(recorded.as_slice(), expected.as_slice());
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
