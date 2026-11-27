//! Strictly lazy macOS EventKit adapter for one week of Calendar events and due Reminders.
//!
//! Safety & memory invariants:
//! - Never instantiates `EKEventStore` at startup or while Calendar is `Disabled`, and never
//!   for a passive status check (uses static `authorizationStatusForEntityType` first). A
//!   store is created only when access is already granted or the user explicitly requests it.
//! - Guards `requestFullAccess*` against missing `Info.plist` usage descriptions to
//!   prevent macOS 14+ TCC `SIGABRT` crashes in unbundled dev/test binaries.
//! - Calendar and Reminders prompts are requested independently and never block the worker;
//!   each completion reports back, re-reads TCC, and resets the pre-grant store before the
//!   first authorized week is fetched.
//! - Guards against passing an empty `NSArray<EKCalendar>` to EventKit predicates
//!   (which EventKit interprets as *all* calendars instead of zero).
//! - Subscribes exclusively to `EKEventStoreChangedNotification` with zero polling timers
//!   and cleanly unregisters observer + joins its single idle-blocked worker on shutdown/drop.

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use block2::RcBlock;
    use glance_core::calendar::{
        CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
        CalendarWeekSnapshot, DAYS_PER_WEEK, MAX_WEEK_ITEMS, SECONDS_PER_DAY,
    };
    use glance_core::platform::PlatformEvent;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ProtocolObject};
    use objc2_core_graphics::{CGColor, CGColorRenderingIntent, CGColorSpace};
    use objc2_event_kit::{
        EKAuthorizationStatus, EKCalendar, EKEntityType, EKEvent, EKEventStore,
        EKEventStoreChangedNotification, EKReminder,
    };
    use objc2_foundation::{
        NSArray, NSBundle, NSCalendar, NSCalendarOptions, NSCalendarUnit, NSDate,
        NSDateComponentUndefined, NSDateFormatter, NSError, NSNotification, NSNotificationCenter,
        NSObjectProtocol, NSString, NSTimeZone,
    };

    use crate::calendar_auth::{
        CalendarBackend, CalendarWorker, CalendarWorkerMessage, EventSink, GrantKind, PublishedAuth,
    };

    const REMINDER_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
    const STORE_CHANGE_COALESCE_DELAY: Duration = Duration::from_millis(50);

    /// Combines EventKit's event and reminder authorization statuses into Glance's
    /// unified [`CalendarAuthStatus`].
    pub fn combine_auth_statuses(
        events: EKAuthorizationStatus,
        reminders: EKAuthorizationStatus,
    ) -> CalendarAuthStatus {
        if events == EKAuthorizationStatus::FullAccess
            || reminders == EKAuthorizationStatus::FullAccess
        {
            CalendarAuthStatus::Authorized
        } else if events == EKAuthorizationStatus::NotDetermined
            || reminders == EKAuthorizationStatus::NotDetermined
        {
            CalendarAuthStatus::NotDetermined
        } else {
            CalendarAuthStatus::Denied
        }
    }

    /// Queries macOS EventKit authorization status without instantiating `EKEventStore`.
    pub fn current_authorization_status() -> CalendarAuthStatus {
        // SAFETY: `authorizationStatusForEntityType:` is a thread-safe class method that
        // reads TCC status without creating an `EKEventStore` or XPC session.
        let (events, reminders) = unsafe {
            (
                EKEventStore::authorizationStatusForEntityType(EKEntityType::Event),
                EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder),
            )
        };
        combine_auth_statuses(events, reminders)
    }

    /// Returns `true` when the active app bundle declares a Calendar privacy usage string.
    pub fn has_calendar_usage_description() -> bool {
        bundle_has_non_empty_key("NSCalendarsFullAccessUsageDescription")
            || bundle_has_non_empty_key("NSCalendarsUsageDescription")
    }

    /// Returns `true` when the active app bundle declares a Reminders privacy usage string.
    pub fn has_reminders_usage_description() -> bool {
        bundle_has_non_empty_key("NSRemindersFullAccessUsageDescription")
            || bundle_has_non_empty_key("NSRemindersUsageDescription")
    }

    fn bundle_has_non_empty_key(key: &str) -> bool {
        let bundle = NSBundle::mainBundle();
        let Some(info) = bundle.infoDictionary() else {
            return false;
        };
        let ns_key = NSString::from_str(key);
        let Some(val) = info.objectForKey(&ns_key) else {
            return false;
        };
        val.downcast_ref::<NSString>()
            .is_some_and(|s| !s.to_string().trim().is_empty())
    }

    enum WorkerMsg {
        RequestAccess,
        Refresh { week_offset_weeks: i32 },
        Recheck,
        StoreChanged,
        GrantCompleted { kind: GrantKind, granted: bool },
        SetReminderCompleted { id: String, completed: bool },
        Shutdown,
    }

    struct WorkerHandle {
        tx: mpsc::Sender<WorkerMsg>,
        join: Option<JoinHandle<()>>,
    }

    /// Strictly lazy EventKit controller.
    ///
    /// Spawns zero background threads, zero `EKEventStore` instances, and zero notification
    /// observers until Calendar is both enabled and either already authorized or explicitly
    /// requested inside a bundle with valid privacy usage descriptions.
    pub struct LazyEventKitAdapter {
        sink: EventSink,
        published: PublishedAuth,
        worker: Option<WorkerHandle>,
    }

    impl LazyEventKitAdapter {
        pub fn new(sink: EventSink) -> Self {
            Self {
                sink,
                published: PublishedAuth::new(),
                worker: None,
            }
        }

        /// Returns `true` only after the lazy background worker has been started.
        pub fn is_store_initialized(&self) -> bool {
            self.worker.is_some()
        }

        /// Handles `PlatformCommand::InitCalendar` lazily without instantiating `EKEventStore`
        /// unless access is already granted.
        pub fn init(&mut self) {
            let status = current_authorization_status();
            if status == CalendarAuthStatus::Authorized {
                self.ensure_worker_started();
            }
            self.published.publish(&self.sink, status);
        }

        /// Lightweight TCC re-read issued when the notch expands without access, so a grant
        /// made in System Settings is picked up without a relaunch. Never touches a store
        /// unless access was just granted.
        pub fn recheck_auth(&mut self) {
            if self.worker.is_some() {
                self.send(WorkerMsg::Recheck);
                return;
            }
            let status = current_authorization_status();
            if status == CalendarAuthStatus::Authorized {
                self.ensure_worker_started();
                self.send(WorkerMsg::Recheck);
                return;
            }
            self.published.publish(&self.sink, status);
        }

        /// Handles `PlatformCommand::RequestCalendarAccess` safely, guarding against
        /// macOS 14+ TCC `SIGABRT` when `Info.plist` privacy keys are absent.
        pub fn request_access(&mut self) {
            let status = current_authorization_status();
            if status == CalendarAuthStatus::Authorized {
                self.ensure_worker_started();
                self.published.publish(&self.sink, status);
                return;
            }
            if status == CalendarAuthStatus::Denied {
                self.published.publish(&self.sink, status);
                return;
            }
            if !has_calendar_usage_description() && !has_reminders_usage_description() {
                // Never invoke `requestFullAccess*` without Info.plist privacy strings;
                // macOS 14+ TCC aborts the process immediately with SIGABRT.
                self.published
                    .publish(&self.sink, CalendarAuthStatus::Denied);
                return;
            }
            self.ensure_worker_started();
            self.send(WorkerMsg::RequestAccess);
        }

        /// Handles `PlatformCommand::RefreshCalendar` for the requested week.
        ///
        /// A refresh is passive: it can discover an upgrade, but it never publishes a
        /// downgrade, so a grant can never fall back to "grant access" mid-prompt.
        pub fn refresh(&mut self, week_offset_weeks: i32) {
            if self.worker.is_none() {
                if current_authorization_status() == CalendarAuthStatus::Authorized {
                    self.ensure_worker_started();
                    self.send(WorkerMsg::Refresh { week_offset_weeks });
                }
                return;
            }
            self.send(WorkerMsg::Refresh { week_offset_weeks });
        }

        /// Handles `PlatformCommand::SetReminderCompleted`.
        pub fn set_reminder_completed(&mut self, id: String, completed: bool) {
            if self.worker.is_none() {
                (self.sink)(PlatformEvent::CalendarReminderSaveFailed {
                    id,
                    reverted_completed: !completed,
                });
                return;
            }
            self.send(WorkerMsg::SetReminderCompleted { id, completed });
        }

        /// Tears down the background EventKit worker, notification observer, and `EKEventStore`.
        pub fn shutdown(&mut self) {
            if let Some(mut handle) = self.worker.take() {
                if handle.tx.send(WorkerMsg::Shutdown).is_err() {
                    // Worker already exited.
                }
                if let Some(join) = handle.join.take()
                    && join.join().is_err()
                {
                    // Worker exited abnormally; nothing to propagate on teardown.
                }
            }
        }

        fn send(&self, msg: WorkerMsg) {
            if let Some(worker) = &self.worker
                && worker.tx.send(msg).is_err()
            {
                // Worker exited before receiving message.
            }
        }

        fn ensure_worker_started(&mut self) {
            if self.worker.is_some() {
                return;
            }
            let (tx, rx) = mpsc::channel::<WorkerMsg>();
            let observer_tx = tx.clone();
            let sink = Arc::clone(&self.sink);
            let published = self.published.clone();
            let change_pending = Arc::new(AtomicBool::new(false));
            let worker_change_pending = Arc::clone(&change_pending);

            let join = thread::Builder::new()
                .name("glance-eventkit".into())
                .spawn(move || {
                    run_eventkit_worker(rx, observer_tx, sink, published, worker_change_pending)
                })
                .ok();

            if join.is_some() {
                self.worker = Some(WorkerHandle { tx, join });
            }
        }
    }

    impl Drop for LazyEventKitAdapter {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    struct StoreObserver {
        token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl Drop for StoreObserver {
        fn drop(&mut self) {
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: `self.token` was returned by `addObserverForName_object_queue_usingBlock`
            // on `NSNotificationCenter::defaultCenter()` and has not yet been removed.
            unsafe {
                center.removeObserver(self.token.as_ref());
            }
        }
    }

    fn install_store_change_observer(
        store: &EKEventStore,
        tx: mpsc::Sender<WorkerMsg>,
        change_pending: Arc<AtomicBool>,
    ) -> StoreObserver {
        let center = NSNotificationCenter::defaultCenter();
        let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !change_pending.swap(true, Ordering::AcqRel)
                    && tx.send(WorkerMsg::StoreChanged).is_err()
                {
                    // Worker shutting down.
                }
            }))
            .is_err()
            {
                // Never unwind across Objective-C FFI boundary.
            }
        });

        // SAFETY: `EKEventStoreChangedNotification` is a static EventKit constant,
        // `store` stays alive strictly longer than the returned `StoreObserver`, and
        // `NSNotificationCenter` copies the block until `removeObserver` runs in `Drop`.
        let token = unsafe {
            let store_obj: &AnyObject = store;
            center.addObserverForName_object_queue_usingBlock(
                Some(EKEventStoreChangedNotification),
                Some(store_obj),
                None,
                &block,
            )
        };
        StoreObserver { token }
    }

    /// Owns one EventKit store and its change observer.
    ///
    /// Field order is deliberate: Rust drops fields in declaration order, so the observer is
    /// removed from `NSNotificationCenter` strictly before the store it observes.
    struct EventKitStore {
        _observer: StoreObserver,
        store: Retained<EKEventStore>,
    }

    impl EventKitStore {
        fn store(&self) -> &EKEventStore {
            &self.store
        }
    }

    /// Production [`CalendarBackend`] over a real `EKEventStore`.
    struct EventKitBackend {
        tx: mpsc::Sender<WorkerMsg>,
        sink: EventSink,
        change_pending: Arc<AtomicBool>,
    }

    impl CalendarBackend for EventKitBackend {
        type Store = EventKitStore;

        fn authorization_status(&self) -> CalendarAuthStatus {
            current_authorization_status()
        }

        fn create_store(&mut self) -> EventKitStore {
            // SAFETY: Instantiating `EKEventStore::new()` on the dedicated worker thread is
            // safe and keeps EventKit XPC off the UI main thread.
            let store = unsafe { EKEventStore::new() };
            let observer = install_store_change_observer(
                &store,
                self.tx.clone(),
                Arc::clone(&self.change_pending),
            );
            EventKitStore {
                _observer: observer,
                store,
            }
        }

        fn request_events_access(&mut self, store: &EventKitStore) {
            request_events_access(store.store(), self.tx.clone());
        }

        fn request_reminders_access(&mut self, store: &EventKitStore) {
            request_reminders_access(store.store(), self.tx.clone());
        }

        fn fetch_week(&mut self, store: &EventKitStore, week_offset_weeks: i32) {
            deliver_week_snapshot(store.store(), &self.sink, week_offset_weeks);
        }

        fn set_reminder_completed(
            &mut self,
            store: &EventKitStore,
            id: &str,
            completed: bool,
        ) -> bool {
            save_reminder_completed(store.store(), id, completed)
        }
    }

    fn run_eventkit_worker(
        rx: mpsc::Receiver<WorkerMsg>,
        observer_tx: mpsc::Sender<WorkerMsg>,
        sink: EventSink,
        published: PublishedAuth,
        change_pending: Arc<AtomicBool>,
    ) {
        let backend = EventKitBackend {
            tx: observer_tx,
            sink: Arc::clone(&sink),
            change_pending: Arc::clone(&change_pending),
        };
        let mut worker = CalendarWorker::new(backend, published, Arc::clone(&sink));

        while let Ok(msg) = rx.recv() {
            match msg {
                WorkerMsg::StoreChanged => {
                    // Coalesce bursts of back-to-back EventKit change notifications cleanly.
                    thread::sleep(STORE_CHANGE_COALESCE_DELAY);
                    change_pending.store(false, Ordering::Release);
                    let mut deferred = Vec::new();
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            WorkerMsg::Shutdown => return,
                            WorkerMsg::StoreChanged => {}
                            other => deferred.push(other),
                        }
                    }
                    if !dispatch_calendar_message(&mut worker, &sink, WorkerMsg::StoreChanged) {
                        return;
                    }
                    for msg in deferred {
                        if !dispatch_calendar_message(&mut worker, &sink, msg) {
                            return;
                        }
                    }
                }
                other => {
                    if !dispatch_calendar_message(&mut worker, &sink, other) {
                        return;
                    }
                }
            }
        }
    }

    fn dispatch_calendar_message(
        worker: &mut CalendarWorker<EventKitBackend>,
        sink: &EventSink,
        msg: WorkerMsg,
    ) -> bool {
        match msg {
            WorkerMsg::Shutdown => {
                worker.handle(CalendarWorkerMessage::Shutdown);
                false
            }
            WorkerMsg::RequestAccess => worker.handle(CalendarWorkerMessage::RequestAccess),
            WorkerMsg::Refresh { week_offset_weeks } => {
                worker.handle(CalendarWorkerMessage::Refresh { week_offset_weeks })
            }
            WorkerMsg::Recheck => worker.handle(CalendarWorkerMessage::Recheck),
            WorkerMsg::StoreChanged => worker.handle(CalendarWorkerMessage::StoreChanged),
            WorkerMsg::GrantCompleted { kind, granted } => {
                worker.handle(CalendarWorkerMessage::GrantCompleted { kind, granted })
            }
            WorkerMsg::SetReminderCompleted { id, completed } => {
                if !worker.set_reminder_completed(&id, completed) {
                    sink(PlatformEvent::CalendarReminderSaveFailed {
                        id,
                        reverted_completed: !completed,
                    });
                }
                true
            }
        }
    }

    /// Starts one non-blocking Calendar full-access request; the completion reports back.
    fn request_events_access(store: &EKEventStore, tx: mpsc::Sender<WorkerMsg>) {
        if !has_calendar_usage_description() {
            return;
        }
        // SAFETY: `authorizationStatusForEntityType` is a static TCC status read.
        let status = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
        if status != EKAuthorizationStatus::NotDetermined {
            return;
        }

        let block = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if tx
                    .send(WorkerMsg::GrantCompleted {
                        kind: GrantKind::Events,
                        granted: granted.as_bool(),
                    })
                    .is_err()
                {
                    // Worker shutting down.
                }
            }))
            .is_err()
            {
                // Never unwind across Objective-C FFI boundary.
            }
        });
        // SAFETY: `has_calendar_usage_description()` was verified non-empty. EventKit copies
        // the completion block; the request itself returns immediately.
        unsafe {
            store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&block));
        }
    }

    /// Starts one non-blocking Reminders full-access request; the completion reports back.
    fn request_reminders_access(store: &EKEventStore, tx: mpsc::Sender<WorkerMsg>) {
        if !has_reminders_usage_description() {
            return;
        }
        // SAFETY: `authorizationStatusForEntityType` is a static TCC status read.
        let status =
            unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder) };
        if status != EKAuthorizationStatus::NotDetermined {
            return;
        }

        let block = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if tx
                    .send(WorkerMsg::GrantCompleted {
                        kind: GrantKind::Reminders,
                        granted: granted.as_bool(),
                    })
                    .is_err()
                {
                    // Worker shutting down.
                }
            }))
            .is_err()
            {
                // Never unwind across Objective-C FFI boundary.
            }
        });
        // SAFETY: `has_reminders_usage_description()` was verified non-empty. EventKit copies
        // the completion block; the request itself returns immediately.
        unsafe {
            store.requestFullAccessToRemindersWithCompletion(RcBlock::as_ptr(&block));
        }
    }

    struct WeekRange {
        bounds: Vec<CalendarDayBounds>,
        start: Retained<NSDate>,
        end: Retained<NSDate>,
        next_midnight_epoch_secs: i64,
    }

    fn week_range(
        cal: &NSCalendar,
        time_zone: &NSTimeZone,
        now: &NSDate,
        week_offset_weeks: i32,
    ) -> WeekRange {
        let today_start = cal.startOfDayForDate(now);
        let today_start_epoch_secs = today_start.timeIntervalSince1970().floor() as i64;
        let weekday = cal.component_fromDate(NSCalendarUnit::Weekday, &today_start) as i64;
        let first_weekday = cal.firstWeekday() as i64;
        let days_since_week_start = (weekday - first_weekday).rem_euclid(7);
        let week_start = cal
            .dateByAddingUnit_value_toDate_options(
                NSCalendarUnit::Day,
                -days_since_week_start as isize,
                &today_start,
                NSCalendarOptions::empty(),
            )
            .unwrap_or_else(|| {
                NSDate::dateWithTimeIntervalSince1970(
                    (today_start_epoch_secs - days_since_week_start * SECONDS_PER_DAY) as f64,
                )
            });
        let week_start = if week_offset_weeks == 0 {
            week_start
        } else {
            cal.dateByAddingUnit_value_toDate_options(
                NSCalendarUnit::Day,
                i64::from(week_offset_weeks) as isize * 7,
                &week_start,
                NSCalendarOptions::empty(),
            )
            .unwrap_or(week_start)
        };
        let next_midnight = cal
            .dateByAddingUnit_value_toDate_options(
                NSCalendarUnit::Day,
                1,
                &today_start,
                NSCalendarOptions::empty(),
            )
            .unwrap_or_else(|| {
                NSDate::dateWithTimeIntervalSince1970(
                    (today_start_epoch_secs + SECONDS_PER_DAY) as f64,
                )
            });

        // `EEE` and `d` are localized by the user's locale; the UI owns the layout.
        let weekday_formatter = NSDateFormatter::new();
        weekday_formatter.setDateFormat(Some(&NSString::from_str("EEE")));
        weekday_formatter.setTimeZone(Some(time_zone));
        let date_formatter = NSDateFormatter::new();
        date_formatter.setDateFormat(Some(&NSString::from_str("d")));
        date_formatter.setTimeZone(Some(time_zone));

        let mut bounds = Vec::with_capacity(DAYS_PER_WEEK);
        let mut cursor = week_start.clone();
        for _ in 0..DAYS_PER_WEEK {
            let start_epoch_secs = cursor.timeIntervalSince1970().floor() as i64;
            let next_day = cal
                .dateByAddingUnit_value_toDate_options(
                    NSCalendarUnit::Day,
                    1,
                    &cursor,
                    NSCalendarOptions::empty(),
                )
                .unwrap_or_else(|| {
                    NSDate::dateWithTimeIntervalSince1970(
                        (start_epoch_secs + SECONDS_PER_DAY) as f64,
                    )
                });
            bounds.push(CalendarDayBounds {
                start_epoch_secs,
                end_epoch_secs: next_day.timeIntervalSince1970().floor() as i64,
                utc_offset_secs: time_zone.secondsFromGMTForDate(&cursor) as i32,
                weekday_label: weekday_formatter.stringFromDate(&cursor).to_string(),
                date_label: date_formatter.stringFromDate(&cursor).to_string(),
            });
            cursor = next_day;
        }

        WeekRange {
            bounds,
            start: week_start,
            end: cursor,
            next_midnight_epoch_secs: next_midnight.timeIntervalSince1970().floor() as i64,
        }
    }

    /// Pure `NSCalendar` week-boundary computation used by the lazy adapter and live tests.
    ///
    /// Returns `(seven day bounds, week end epoch, next local midnight epoch)` for
    /// `week_offset_weeks` relative to `now` in `time_zone`, using explicit system calendar
    /// day arithmetic so 23/25-hour DST days and non-local zones land correctly.
    pub fn week_day_bounds(
        calendar: &NSCalendar,
        time_zone: &NSTimeZone,
        now: &NSDate,
        week_offset_weeks: i32,
    ) -> (Vec<CalendarDayBounds>, i64, i64) {
        let range = week_range(calendar, time_zone, now, week_offset_weeks);
        (
            range.bounds,
            range.end.timeIntervalSince1970().floor() as i64,
            range.next_midnight_epoch_secs,
        )
    }

    fn deliver_week_snapshot(store: &EKEventStore, sink: &EventSink, week_offset_weeks: i32) {
        let now = NSDate::now();
        let now_epoch_secs = now.timeIntervalSince1970().floor() as i64;
        let cal = NSCalendar::currentCalendar();
        let time_zone = NSTimeZone::localTimeZone();
        let range = week_range(&cal, &time_zone, &now, week_offset_weeks);
        let today_start_epoch_secs =
            cal.startOfDayForDate(&now).timeIntervalSince1970().floor() as i64;

        // SAFETY: `authorizationStatusForEntityType` is a thread-safe class method.
        let (events_auth, reminders_auth) = unsafe {
            (
                EKEventStore::authorizationStatusForEntityType(EKEntityType::Event),
                EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder),
            )
        };

        let mut items = Vec::new();
        if events_auth == EKAuthorizationStatus::FullAccess {
            items.extend(fetch_week_events(
                store,
                &range.start,
                &range.end,
                &time_zone,
            ));
        }
        if reminders_auth == EKAuthorizationStatus::FullAccess {
            items.extend(fetch_due_reminders(
                store,
                &range.end,
                today_start_epoch_secs,
                &time_zone,
            ));
        }

        let snapshot = CalendarWeekSnapshot::new(
            week_offset_weeks,
            range.next_midnight_epoch_secs,
            range.bounds,
            items,
            now_epoch_secs,
        );
        sink(PlatformEvent::CalendarUpdated {
            snapshot,
            now_epoch_secs,
        });
    }

    fn fetch_week_events(
        store: &EKEventStore,
        week_start: &NSDate,
        week_end: &NSDate,
        time_zone: &NSTimeZone,
    ) -> Vec<CalendarItem> {
        // SAFETY: `store` is owned exclusively by this worker thread and access is authorized.
        let calendars = unsafe { store.calendarsForEntityType(EKEntityType::Event) };
        if calendars.count() == 0 {
            // CRITICAL EventKit quirk: passing an empty NSArray means ALL calendars, not zero.
            return Vec::new();
        }

        // SAFETY: `week_start`, `week_end`, and non-empty `calendars` are valid ObjC objects.
        let events: Retained<NSArray<EKEvent>> = unsafe {
            let pred = store.predicateForEventsWithStartDate_endDate_calendars(
                week_start,
                week_end,
                Some(&calendars),
            );
            store.eventsMatchingPredicate(&pred)
        };

        let mut out = Vec::with_capacity(events.count().min(MAX_WEEK_ITEMS));
        for i in 0..events.count() {
            if out.len() > MAX_WEEK_ITEMS {
                break;
            }
            let ev = events.objectAtIndex(i);
            // SAFETY: EventKit getters on live `EKEvent` owned by `store` on this worker thread.
            let (id, title, start_secs, end_secs, is_all_day, cal_id, color, utc_offset_secs) = unsafe {
                let id = ev.calendarItemIdentifier().to_string();
                let title = ev.title().to_string();
                let start_date = ev.startDate();
                let start_secs = start_date.timeIntervalSince1970().floor() as i64;
                let end_secs = ev.endDate().timeIntervalSince1970().floor() as i64;
                let is_all_day = ev.isAllDay();
                let (cal_id, color) = calendar_meta(ev.calendar().as_deref());
                let utc_offset_secs = time_zone.secondsFromGMTForDate(&start_date) as i32;
                (
                    id,
                    title,
                    start_secs,
                    end_secs,
                    is_all_day,
                    cal_id,
                    color,
                    utc_offset_secs,
                )
            };
            out.push(CalendarItem {
                id,
                calendar_id: cal_id,
                title,
                color,
                start_epoch_secs: start_secs,
                end_epoch_secs: end_secs.max(start_secs),
                is_all_day,
                kind: CalendarItemKind::Event,
                utc_offset_secs: Some(utc_offset_secs),
            });
        }
        out
    }

    fn fetch_due_reminders(
        store: &EKEventStore,
        week_end: &NSDate,
        today_start_epoch_secs: i64,
        time_zone: &Retained<NSTimeZone>,
    ) -> Vec<CalendarItem> {
        // SAFETY: `store` is owned by this worker thread and reminder access is authorized.
        let calendars = unsafe { store.calendarsForEntityType(EKEntityType::Reminder) };
        if calendars.count() == 0 {
            // CRITICAL EventKit quirk: never pass an empty NSArray to EventKit predicates.
            return Vec::new();
        }

        // One bounded fetch: `start = None` includes overdue and undated reminders, while the
        // explicit week end excludes everything due later. The callback caps retained rows.
        // SAFETY: `week_end` and non-empty `calendars` are valid ObjC objects.
        let pred = unsafe {
            store.predicateForIncompleteRemindersWithDueDateStarting_ending_calendars(
                None,
                Some(week_end),
                Some(&calendars),
            )
        };

        let result: Arc<(Mutex<Option<Vec<CalendarItem>>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let result_cb = Arc::clone(&result);
        let fallback_start = today_start_epoch_secs;
        let time_zone = time_zone.clone();

        let block = RcBlock::new(move |reminders_ptr: *mut NSArray<EKReminder>| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut parsed = Vec::new();
                // SAFETY: EventKit passes either null or a valid `NSArray<EKReminder>` for the
                // duration of the completion callback.
                if let Some(arr) = unsafe { reminders_ptr.as_ref() } {
                    let cb_cal = NSCalendar::currentCalendar();
                    parsed.reserve(arr.count().min(MAX_WEEK_ITEMS));
                    for i in 0..arr.count() {
                        if parsed.len() > MAX_WEEK_ITEMS {
                            break;
                        }
                        let rem = arr.objectAtIndex(i);
                        // SAFETY: Live `EKReminder` getters inside completion callback.
                        let item = unsafe {
                            let id = rem.calendarItemIdentifier().to_string();
                            let title = rem.title().to_string();
                            let completed = rem.isCompleted();
                            let (cal_id, color) = calendar_meta(rem.calendar().as_deref());
                            let (due_secs, is_all_day, utc_offset_secs) = match rem
                                .dueDateComponents()
                            {
                                Some(comps) => {
                                    let is_all_day = comps.hour() == NSDateComponentUndefined;
                                    let due_date = cb_cal.dateFromComponents(&comps);
                                    let secs = due_date
                                        .as_ref()
                                        .map(|d| d.timeIntervalSince1970().floor() as i64)
                                        .unwrap_or(fallback_start);
                                    let offset = due_date.as_ref().map_or_else(
                                        || {
                                            time_zone.secondsFromGMTForDate(
                                                &NSDate::dateWithTimeIntervalSince1970(secs as f64),
                                            ) as i32
                                        },
                                        |d| time_zone.secondsFromGMTForDate(d) as i32,
                                    );
                                    (secs, is_all_day, offset)
                                }
                                // Undated reminders belong to today.
                                None => {
                                    let today_offset = time_zone.secondsFromGMTForDate(
                                        &NSDate::dateWithTimeIntervalSince1970(
                                            fallback_start as f64,
                                        ),
                                    ) as i32;
                                    (fallback_start, true, today_offset)
                                }
                            };
                            CalendarItem {
                                id,
                                calendar_id: cal_id,
                                title,
                                color,
                                start_epoch_secs: due_secs,
                                end_epoch_secs: due_secs,
                                is_all_day,
                                kind: CalendarItemKind::Reminder { completed },
                                utc_offset_secs: Some(utc_offset_secs),
                            }
                        };
                        parsed.push(item);
                    }
                }
                if let Ok(mut guard) = result_cb.0.lock() {
                    *guard = Some(parsed);
                    result_cb.1.notify_one();
                }
            }))
            .is_err()
            {
                // Never unwind across Objective-C FFI boundary.
            }
        });

        // SAFETY: `pred` and `block` are valid; `fetch_token` is cancelled on timeout below.
        let fetch_token =
            unsafe { store.fetchRemindersMatchingPredicate_completion(&pred, &block) };

        let Ok(mut guard) = result.0.lock() else {
            return Vec::new();
        };
        while guard.is_none() {
            match result.1.wait_timeout(guard, REMINDER_FETCH_TIMEOUT) {
                Ok((next, timeout)) => {
                    guard = next;
                    if timeout.timed_out() {
                        // SAFETY: `fetch_token` was returned by `fetchRemindersMatchingPredicate_completion`.
                        unsafe {
                            store.cancelFetchRequest(&fetch_token);
                        }
                        break;
                    }
                }
                Err(_) => return Vec::new(),
            }
        }
        guard.take().unwrap_or_default()
    }

    fn save_reminder_completed(store: &EKEventStore, id: &str, completed: bool) -> bool {
        let ns_id = NSString::from_str(id);
        // SAFETY: `store` is owned by this worker thread; downcasting `EKCalendarItem` to
        // `EKReminder` checks runtime ObjC class before mutating `completed` and saving.
        unsafe {
            store
                .calendarItemWithIdentifier(&ns_id)
                .and_then(|item| item.downcast::<EKReminder>().ok())
                .is_some_and(|reminder| {
                    reminder.setCompleted(completed);
                    store.saveReminder_commit_error(&reminder, true).is_ok()
                })
        }
    }

    fn calendar_meta(cal: Option<&EKCalendar>) -> (String, CalendarColor) {
        let Some(cal) = cal else {
            return (String::new(), CalendarColor::DEFAULT_BLUE);
        };
        // SAFETY: Live `EKCalendar` getters on worker thread.
        let (id, cg_color) = unsafe { (cal.calendarIdentifier().to_string(), cal.CGColor()) };
        let color = cg_color
            .as_deref()
            .and_then(cg_color_to_srgb)
            .unwrap_or(CalendarColor::DEFAULT_BLUE);
        (id, color)
    }

    fn cg_color_to_srgb(color: &CGColor) -> Option<CalendarColor> {
        let rgb_space = CGColorSpace::new_device_rgb()?;
        // SAFETY: `rgb_space` and `color` are valid CoreGraphics references.
        let matched = unsafe {
            CGColor::new_copy_by_matching_to_color_space(
                Some(&rgb_space),
                CGColorRenderingIntent::RenderingIntentDefault,
                Some(color),
                None,
            )
        };
        let target: &CGColor = matched.as_deref().unwrap_or(color);
        let count = CGColor::number_of_components(Some(target));
        let ptr = CGColor::components(Some(target));
        if ptr.is_null() || count == 0 {
            return None;
        }
        // SAFETY: `CGColorGetComponents` returns a pointer to `count` valid `CGFloat`s owned
        // by `target`, which lives through the end of this function.
        let components = unsafe { std::slice::from_raw_parts(ptr, count) };
        let to_u8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if components.len() >= 3 {
            Some(CalendarColor::new(
                to_u8(components[0]),
                to_u8(components[1]),
                to_u8(components[2]),
            ))
        } else {
            // Grayscale fallback
            let gray = to_u8(components[0]);
            Some(CalendarColor::new(gray, gray, gray))
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    LazyEventKitAdapter, combine_auth_statuses, current_authorization_status,
    has_calendar_usage_description, has_reminders_usage_description, week_day_bounds,
};
