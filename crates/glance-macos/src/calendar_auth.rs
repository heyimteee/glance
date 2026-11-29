//! Pure authorization/worker policy shared by the macOS EventKit adapter and its tests.
//!
//! The policy owns no Objective-C objects. It decides *when* a status is published, when a
//! store must be replaced (dropping the old one, and therefore its observer, first), and when
//! a week must be fetched. [`crate::calendar`] injects the real `EKEventStore` backend; tests
//! inject a fake auth provider and store factory.
//!
//! Invariants:
//! - A status is published only when it actually changed.
//! - A passive refresh can upgrade to authorized but never downgrades a granted state.
//! - Any authorization arriving after a prompt replaces the pre-grant store, because
//!   EventKit stores used before a grant do not see calendar data until they are reset.

use std::sync::{Arc, Mutex};

use glance_core::calendar::CalendarAuthStatus;
use glance_core::platform::PlatformEvent;

/// Receives platform events from the worker.
pub type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

/// Which EventKit entity a grant request or completion belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantKind {
    Events,
    Reminders,
}

/// Messages processed by [`CalendarWorker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarWorkerMessage {
    /// First show: read TCC and create the store only when already authorized.
    Init,
    /// Prompt for both entity types independently; never blocks on either prompt.
    RequestAccess,
    /// Re-read TCC and load one week if authorized.
    Refresh { week_offset_weeks: i32 },
    /// Lightweight TCC read without touching a store (emitted while expanding unauthorized).
    Recheck,
    /// `EKEventStoreChangedNotification` observed on the current store.
    StoreChanged,
    /// One `requestFullAccess*` completion callback fired.
    GrantCompleted { kind: GrantKind, granted: bool },
    /// Tear down the worker and release the store (and its observer).
    Shutdown,
}

/// EventKit operations needed by [`CalendarWorker`], injectable for deterministic tests.
pub trait CalendarBackend {
    /// Store handle whose `Drop` removes the change observer before releasing the store.
    type Store;

    /// Reads TCC without creating or touching a store. Must stay cheap.
    fn authorization_status(&self) -> CalendarAuthStatus;

    /// Creates a fresh store and installs its change observer.
    fn create_store(&mut self) -> Self::Store;

    /// Starts a non-blocking full-access request for Calendar events.
    fn request_events_access(&mut self, store: &Self::Store);

    /// Starts a non-blocking full-access request for Reminders.
    fn request_reminders_access(&mut self, store: &Self::Store);

    /// Fetches one week from `store` and publishes `CalendarUpdated`.
    fn fetch_week(&mut self, store: &Self::Store, week_offset_weeks: i32);

    /// Persists a reminder completion through `store`; `false` when the save failed.
    fn set_reminder_completed(&mut self, store: &Self::Store, id: &str, completed: bool) -> bool;
}

/// Monotonic "last published status" shared by the main-thread adapter and its worker.
///
/// Both can read TCC during a grant, so a single cell keeps `CalendarAuthChanged` limited to
/// real transitions regardless of which side observed the change first.
#[derive(Clone, Debug, Default)]
pub struct PublishedAuth {
    last: Arc<Mutex<Option<CalendarAuthStatus>>>,
}

impl PublishedAuth {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the currently published status, if any.
    pub fn current(&self) -> Option<CalendarAuthStatus> {
        self.last.lock().ok().and_then(|guard| *guard)
    }

    /// Publishes `status` only when it differs from the last published status.
    ///
    /// Returns `true` when the event was emitted.
    pub fn publish(&self, sink: &EventSink, status: CalendarAuthStatus) -> bool {
        if status == CalendarAuthStatus::Disabled {
            return false;
        }
        let Ok(mut last) = self.last.lock() else {
            return false;
        };
        if *last == Some(status) {
            return false;
        }
        *last = Some(status);
        drop(last);
        sink(PlatformEvent::CalendarAuthChanged(status));
        true
    }
}

/// State machine driving one lazy EventKit worker.
pub struct CalendarWorker<B: CalendarBackend> {
    backend: B,
    published: PublishedAuth,
    sink: EventSink,
    store: Option<B::Store>,
    /// The current store was created before authorization and must be reset before use.
    pre_grant_store: bool,
    events_requested: bool,
    reminders_requested: bool,
}

impl<B: CalendarBackend> CalendarWorker<B> {
    pub fn new(backend: B, published: PublishedAuth, sink: EventSink) -> Self {
        Self {
            backend,
            published,
            sink,
            store: None,
            pre_grant_store: false,
            events_requested: false,
            reminders_requested: false,
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn store(&self) -> Option<&B::Store> {
        self.store.as_ref()
    }

    /// Handles one message. Returns `false` when the worker should exit.
    pub fn handle(&mut self, message: CalendarWorkerMessage) -> bool {
        match message {
            CalendarWorkerMessage::Init | CalendarWorkerMessage::Recheck => {
                self.reconcile(0);
            }
            CalendarWorkerMessage::StoreChanged => {
                self.reconcile(0);
            }
            CalendarWorkerMessage::RequestAccess => self.request_access(),
            CalendarWorkerMessage::GrantCompleted { granted, .. } => {
                self.on_grant_completed(granted);
            }
            CalendarWorkerMessage::Refresh { week_offset_weeks } => {
                self.refresh(week_offset_weeks);
            }
            CalendarWorkerMessage::Shutdown => {
                self.store = None;
                return false;
            }
        }
        true
    }

    /// Persists a reminder completion through the current store.
    pub fn set_reminder_completed(&mut self, id: &str, completed: bool) -> bool {
        match self.store.as_ref() {
            Some(store) => self.backend.set_reminder_completed(store, id, completed),
            None => false,
        }
    }

    /// Re-reads TCC (and the current week when authorized) after init, a recheck or a change.
    fn reconcile(&mut self, week_offset_weeks: i32) {
        let status = self.backend.authorization_status();
        self.published.publish(&self.sink, status);
        if status == CalendarAuthStatus::Authorized {
            self.ensure_authorized_store();
            self.fetch(week_offset_weeks);
        }
    }

    fn request_access(&mut self) {
        let status = self.backend.authorization_status();
        self.published.publish(&self.sink, status);
        match status {
            CalendarAuthStatus::Authorized => {
                // Access was granted between the check and the click: no prompt needed.
                self.ensure_authorized_store();
            }
            CalendarAuthStatus::NotDetermined => {
                self.ensure_store();
                if let Some(store) = self.store.as_ref()
                    && !self.events_requested
                {
                    // One prompt at a time: reminders are requested from the events completion.
                    self.events_requested = true;
                    self.backend.request_events_access(store);
                }
            }
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled => {}
        }
    }

    fn on_grant_completed(&mut self, granted: bool) {
        let status = self.backend.authorization_status();
        self.published.publish(&self.sink, status);
        if status == CalendarAuthStatus::Authorized {
            // A store that existed before the prompt does not see the granted data.
            self.recreate_store();
            self.fetch(0);
            return;
        }
        if status != CalendarAuthStatus::Disabled
            && !self.reminders_requested
        {
            // Sequential prompts: events first, reminders only after the events completion.
            self.reminders_requested = true;
            if let Some(store) = self.store.as_ref() {
                self.backend.request_reminders_access(store);
            }
            return;
        }
        if !granted && status == CalendarAuthStatus::Denied {
            // Both prompts are resolved without access: the prompting store is not needed.
            self.store = None;
            self.pre_grant_store = false;
        }
        // Both completions are in; a later click may ask again if TCC is still undecided.
        self.events_requested = false;
        self.reminders_requested = false;
    }

    fn refresh(&mut self, week_offset_weeks: i32) {
        let status = self.backend.authorization_status();
        if status != CalendarAuthStatus::Authorized {
            // Never publish a downgrade from a passive refresh.
            return;
        }
        self.published.publish(&self.sink, status);
        self.ensure_authorized_store();
        self.fetch(week_offset_weeks);
    }

    fn fetch(&mut self, week_offset_weeks: i32) {
        if let Some(store) = self.store.as_ref() {
            self.backend.fetch_week(store, week_offset_weeks);
        }
    }

    /// Creates the prompt store lazily; it is marked pre-grant while access is not granted.
    fn ensure_store(&mut self) {
        if self.store.is_some() {
            return;
        }
        self.store = Some(self.backend.create_store());
        self.pre_grant_store =
            self.backend.authorization_status() != CalendarAuthStatus::Authorized;
    }

    /// Makes sure the store can see authorized data, resetting a pre-grant store if needed.
    fn ensure_authorized_store(&mut self) {
        if self.pre_grant_store || self.store.is_none() {
            self.recreate_store();
        }
    }

    /// Drops the old store (removing its observer first) and creates a fresh one.
    fn recreate_store(&mut self) {
        self.store = None;
        self.store = Some(self.backend.create_store());
        self.pre_grant_store = false;
    }
}
