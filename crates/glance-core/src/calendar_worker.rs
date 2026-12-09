//! Pure authorization/worker policy shared by the macOS EventKit adapter and its tests.
//!
//! The policy owns no Objective-C objects. It decides *when* a status is published, when a
//! store must be replaced (dropping the old one, and therefore its observer, first), and when
//! a week must be fetched. [`CalendarService`] owns the worker thread and channel and is
//! driver-agnostic: production injects a real `EKEventStore` backend, tests inject a fake
//! EventKit authorizer with scripted TCC statuses and delayed completions. The macOS crate
//! re-exports this module, so production and tests share one policy.
//!
//! Invariants:
//! - A passive status read is published only when it actually changed.
//! - A user-initiated request always reports the current status and always fetches when
//!   authorized, so a click can never be a silent no-op after a cached/stale state.
//! - A passive refresh can upgrade to authorized, and always publishes a Denied downgrade;
//!   only a stale `NotDetermined` read never downgrades a granted state.
//! - Any authorization arriving after a prompt replaces the pre-grant store, because
//!   EventKit stores used before a grant do not see calendar data until they are reset.
//! - Sequential prompts: events first, reminders only from the events completion. A completion
//!   always clears its own in-flight latch, and a later explicit request re-arms.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::calendar::{CalendarAuthStatus, CalendarWeekRequest};
use crate::diag::{self, Level};
use crate::platform::PlatformEvent;

/// Receives platform events from the worker.
pub type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

/// Reads TCC without creating or touching a store. Cheap and thread-safe.
pub type StatusProbe = Arc<dyn Fn() -> CalendarAuthStatus + Send + Sync>;

/// Builds the backend on the calendar worker thread.
pub type BackendFactory<B> = Box<dyn FnOnce(mpsc::Sender<CalendarWorkerMessage>) -> B + Send>;

/// Which EventKit entity a grant request or completion belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantKind {
    Events,
    Reminders,
}

/// Per-entity grants reported as `granted = true` by `requestFullAccess*` completions in this
/// process.
///
/// macOS TCC can keep caching `NotDetermined` for the lifetime of an ad-hoc process even after
/// the user clicks Allow. Forwarding these per-entity grants lets the EventKit adapter query
/// only the granted entity while `NotDetermined` is cached, without ever querying a `Denied` or
/// `Restricted` entity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrustedCalendarGrants {
    pub events: bool,
    pub reminders: bool,
}

impl TrustedCalendarGrants {
    pub const fn any(self) -> bool {
        self.events || self.reminders
    }

    pub fn grant(&mut self, kind: GrantKind) {
        match kind {
            GrantKind::Events => self.events = true,
            GrantKind::Reminders => self.reminders = true,
        }
    }

    pub fn clear_entity(&mut self, kind: GrantKind) {
        match kind {
            GrantKind::Events => self.events = false,
            GrantKind::Reminders => self.reminders = false,
        }
    }

    pub fn clear(&mut self) {
        self.events = false;
        self.reminders = false;
    }
}

/// Messages processed by [`CalendarWorker`] and exchanged through [`CalendarService`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarWorkerMessage {
    /// First show: read TCC and create the store only when already authorized.
    Init,
    /// User clicked the permission CTA: re-read TCC, then prompt or fetch.
    RequestAccess,
    /// Re-read TCC and load one week if authorized.
    Refresh { week: CalendarWeekRequest },
    /// Lightweight TCC read without touching a store (emitted while expanding unauthorized).
    Recheck,
    /// `EKEventStoreChangedNotification` observed on the current store.
    StoreChanged,
    /// One `requestFullAccess*` completion callback fired.
    GrantCompleted { kind: GrantKind, granted: bool },
    /// Persist a reminder completion through the store.
    SetReminderCompleted { id: String, completed: bool },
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
    ///
    /// `trusted` carries per-entity grants reported by `GrantCompleted { granted: true }` in
    /// this process so the backend can still query granted entities while macOS TCC caches
    /// `NotDetermined`.
    fn fetch_week(
        &mut self,
        store: &Self::Store,
        week: CalendarWeekRequest,
        trusted: TrustedCalendarGrants,
    );

    /// Persists a reminder completion through `store`; `false` when the save failed.
    fn set_reminder_completed(&mut self, store: &Self::Store, id: &str, completed: bool) -> bool;

    /// Per-entity TCC status, used to decide whether the sequential Reminders prompt is still
    /// needed after an events grant. The unified status cannot answer that (an events grant
    /// reads as `Authorized` while reminders are still `NotDetermined`).
    fn entity_status(&self, _kind: GrantKind) -> CalendarAuthStatus {
        self.authorization_status()
    }

    /// Re-reads TCC after a completion that reported a grant before the daemon's write is
    /// visible. The macOS backend polls briefly; fakes return a scripted status.
    fn wait_for_settled_status(&self) -> CalendarAuthStatus {
        self.authorization_status()
    }

    /// Schedules one `Recheck` after a grant so data that appears a moment after the prompt
    /// (TCC/EventKit daemon commit) is fetched without another user action. Fakes record it.
    fn schedule_recheck(&self, _delay: Duration) {}
}

/// Monotonic "last published status" shared by the main-thread service and its worker.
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
        self.publish_inner(sink, status, false)
    }

    /// Publishes `status` even when it equals the last published status.
    ///
    /// Used for explicit user actions: the machine may have missed an earlier event (for
    /// example while the notch was hidden), and a click must always move the UI forward.
    pub fn publish_force(&self, sink: &EventSink, status: CalendarAuthStatus) -> bool {
        self.publish_inner(sink, status, true)
    }

    fn publish_inner(&self, sink: &EventSink, status: CalendarAuthStatus, force: bool) -> bool {
        if status == CalendarAuthStatus::Disabled {
            return false;
        }
        let Ok(mut last) = self.last.lock() else {
            return false;
        };
        let changed = *last != Some(status);
        if !changed && !force {
            return false;
        }
        *last = Some(status);
        drop(last);
        diag::event(Level::Info, "calendar.auth_published")
            .field("status", format_args!("{status:?}"))
            .field("force", force)
            .field("changed", changed)
            .emit();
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
    store_generation: u64,
    /// A prompt completion reported the user allowed even though a later passive TCC read
    /// still says NotDetermined (the per-process cache/identity case). Keep loading the week;
    /// a Denied read or an explicit revoke clears it along with `trusted_grants`.
    auth_trusted: bool,
    /// Per-entity prompt grants reported as `granted = true` in this process.
    trusted_grants: TrustedCalendarGrants,
    /// The week the UI currently wants. Shared with [`CalendarService`] so background
    /// refreshes (store change, recheck) reload the displayed week instead of week 0.
    desired: Arc<Mutex<CalendarWeekRequest>>,
}

impl<B: CalendarBackend> CalendarWorker<B> {
    pub fn new(
        backend: B,
        published: PublishedAuth,
        sink: EventSink,
        desired: Arc<Mutex<CalendarWeekRequest>>,
    ) -> Self {
        Self {
            backend,
            published,
            sink,
            store: None,
            pre_grant_store: false,
            events_requested: false,
            reminders_requested: false,
            store_generation: 0,
            auth_trusted: false,
            trusted_grants: TrustedCalendarGrants::default(),
            desired,
        }
    }

    fn desired_week(&self) -> CalendarWeekRequest {
        *self
            .desired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_desired_week(&self, week: CalendarWeekRequest) {
        *self
            .desired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = week;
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

    /// Monotonic id of the store currently owned by the worker (0 = none yet).
    pub const fn store_generation(&self) -> u64 {
        self.store_generation
    }

    /// Per-entity grants currently trusted from prompt completions in this process.
    pub const fn trusted_grants(&self) -> TrustedCalendarGrants {
        self.trusted_grants
    }

    /// Handles one message. Returns `false` when the worker should exit.
    pub fn handle(&mut self, message: CalendarWorkerMessage) -> bool {
        match message {
            CalendarWorkerMessage::Init | CalendarWorkerMessage::Recheck => {
                self.reconcile();
            }
            CalendarWorkerMessage::StoreChanged => {
                self.reconcile();
            }
            CalendarWorkerMessage::RequestAccess => self.request_access(),
            CalendarWorkerMessage::GrantCompleted { kind, granted } => {
                self.on_grant_completed(kind, granted);
            }
            CalendarWorkerMessage::Refresh { week } => {
                self.refresh(week);
            }
            CalendarWorkerMessage::SetReminderCompleted { id, completed } => {
                if !self.set_reminder_completed(&id, completed) {
                    (self.sink)(PlatformEvent::CalendarReminderSaveFailed {
                        id,
                        reverted_completed: !completed,
                    });
                }
            }
            CalendarWorkerMessage::Shutdown => {
                diag::event(Level::Info, "calendar.worker_shutdown").emit();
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

    /// Clears any per-entity trusted grant whose TCC status is now revoked (`Denied` /
    /// `Disabled`), keeping `auth_trusted` consistent if all prompt-trusted grants were revoked.
    fn prune_revoked_grants(&mut self) {
        let had_trusted = self.trusted_grants.any();
        if matches!(
            self.backend.entity_status(GrantKind::Events),
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled
        ) {
            self.trusted_grants.events = false;
        }
        if matches!(
            self.backend.entity_status(GrantKind::Reminders),
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled
        ) {
            self.trusted_grants.reminders = false;
        }
        if had_trusted && !self.trusted_grants.any() {
            self.auth_trusted = false;
        }
    }

    /// Re-reads TCC (and the current week when authorized) after init, a recheck or a change.
    fn reconcile(&mut self) {
        let status = self.backend.authorization_status();
        self.prune_revoked_grants();
        diag::event(Level::Info, "calendar.recheck")
            .field("status", format_args!("{status:?}"))
            .field("trusted", self.auth_trusted)
            .field("store_gen", self.store_generation)
            .emit();
        if status == CalendarAuthStatus::Authorized {
            self.auth_trusted = true;
        } else if status == CalendarAuthStatus::Denied || status == CalendarAuthStatus::Disabled {
            self.auth_trusted = false;
            self.trusted_grants.clear();
        }
        // Never publish a passive downgrade of a grant this run already applied.
        if !(self.auth_trusted && status == CalendarAuthStatus::NotDetermined) {
            self.published.publish(&self.sink, status);
        }
        if status == CalendarAuthStatus::Authorized || self.auth_trusted {
            self.ensure_authorized_store();
            // A store change or TCC recheck reloads whatever week the notch is showing.
            self.fetch(self.desired_week());
        }
    }

    /// Explicit user request: always report status, then fetch (already granted), prompt,
    /// or leave the denied state for the UI to explain. Never a silent no-op.
    fn request_access(&mut self) {
        let status = self.backend.authorization_status();
        self.prune_revoked_grants();
        diag::event(Level::Info, "calendar.access_requested")
            .field("status", format_args!("{status:?}"))
            .field("trusted", self.auth_trusted)
            .field("events_latched", self.events_requested)
            .field("reminders_latched", self.reminders_requested)
            .emit();
        // Force the transition even when the status is unchanged: the machine may have missed
        // the last event, and a silent click is the stuck-CTA bug.
        let effective_status = if self.auth_trusted && status == CalendarAuthStatus::NotDetermined {
            CalendarAuthStatus::Authorized
        } else {
            status
        };
        self.published.publish_force(&self.sink, effective_status);
        match status {
            CalendarAuthStatus::Authorized => {
                self.auth_trusted = true;
                self.events_requested = false;
                self.reminders_requested = false;
                self.set_desired_week(CalendarWeekRequest::Today);
                self.ensure_authorized_store();
                self.fetch(CalendarWeekRequest::Today);
            }
            CalendarAuthStatus::NotDetermined => {
                if self.auth_trusted {
                    // The user already allowed; this click asks for data, not another prompt.
                    self.set_desired_week(CalendarWeekRequest::Today);
                    self.ensure_authorized_store();
                    self.fetch(CalendarWeekRequest::Today);
                    return;
                }
                self.ensure_store();
                // A click re-arms even a latched prompt: macOS coalesces a request while the
                // system dialog is still open, and re-shows it if it was dismissed. If events
                // were already decided, ask the still-undecided Reminders prompt instead.
                if self.backend.entity_status(GrantKind::Events)
                    == CalendarAuthStatus::NotDetermined
                {
                    self.issue_prompt(GrantKind::Events, true);
                } else {
                    self.issue_prompt(GrantKind::Reminders, true);
                }
            }
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled => {
                self.auth_trusted = false;
                self.trusted_grants.clear();
            }
        }
    }

    /// Issues the next unanswered prompt for `kind`, if EventKit still reports it undecided.
    ///
    /// `user_initiated` requests ignore the in-flight latch (no dead button); completion-driven
    /// reminders requests keep it (never double-prompt).
    fn issue_prompt(&mut self, kind: GrantKind, user_initiated: bool) {
        if self.backend.entity_status(kind) != CalendarAuthStatus::NotDetermined {
            diag::event(Level::Info, "calendar.prompt_skipped")
                .field("kind", format_args!("{kind:?}"))
                .field("reason", "already_decided")
                .emit();
            return;
        }
        let latched = match kind {
            GrantKind::Events => self.events_requested,
            GrantKind::Reminders => self.reminders_requested,
        };
        if latched && !user_initiated {
            return;
        }
        match kind {
            GrantKind::Events => self.events_requested = true,
            GrantKind::Reminders => self.reminders_requested = true,
        }
        let Some(store) = self.store.as_ref() else {
            return;
        };
        diag::event(Level::Info, "calendar.prompt")
            .field("kind", format_args!("{kind:?}"))
            .field("store_gen", self.store_generation)
            .field("user", user_initiated)
            .emit();
        match kind {
            GrantKind::Events => self.backend.request_events_access(store),
            GrantKind::Reminders => self.backend.request_reminders_access(store),
        }
    }

    fn on_grant_completed(&mut self, kind: GrantKind, granted: bool) {
        if granted {
            self.trusted_grants.grant(kind);
        } else {
            self.trusted_grants.clear_entity(kind);
        }
        self.prune_revoked_grants();
        let observed = self.backend.authorization_status();
        // `granted` is the direct answer to the system prompt. TCC can keep reporting
        // NotDetermined for this process after an allow (cache/identity), so a granted
        // completion authorizes the week even when a re-read disagrees. A not-granted
        // completion still gets a bounded settle read for the reverse race.
        let status = if granted {
            CalendarAuthStatus::Authorized
        } else if observed == CalendarAuthStatus::Authorized {
            observed
        } else if observed == CalendarAuthStatus::NotDetermined && self.trusted_grants.any() {
            // The other entity was already granted in this process while TCC caches
            // NotDetermined; denying this prompt must not downgrade that grant.
            CalendarAuthStatus::Authorized
        } else {
            self.backend.wait_for_settled_status()
        };
        if status == CalendarAuthStatus::Denied || status == CalendarAuthStatus::Disabled {
            self.trusted_grants.clear();
        }
        self.auth_trusted = status == CalendarAuthStatus::Authorized;
        diag::event(Level::Info, "calendar.grant")
            .field("kind", format_args!("{kind:?}"))
            .field("granted", granted)
            .field("observed", format_args!("{observed:?}"))
            .field("applied", format_args!("{status:?}"))
            .emit();
        self.published.publish(&self.sink, status);
        match kind {
            GrantKind::Events => self.events_requested = false,
            GrantKind::Reminders => self.reminders_requested = false,
        }

        // A store that existed before the prompt does not see the granted data.
        if status == CalendarAuthStatus::Authorized {
            self.set_desired_week(CalendarWeekRequest::Today);
            self.recreate_store();
            self.fetch(CalendarWeekRequest::Today);
            if granted && observed != CalendarAuthStatus::Authorized {
                // The daemon may commit the store's data a moment later; re-read and refetch
                // without another click. This is cheap and one-shot per grant.
                self.backend.schedule_recheck(Duration::from_secs(1));
            }
        } else if status == CalendarAuthStatus::Denied
            && self.backend.entity_status(GrantKind::Events) != CalendarAuthStatus::NotDetermined
            && self.backend.entity_status(GrantKind::Reminders) != CalendarAuthStatus::NotDetermined
        {
            // Both prompts are resolved without access: the prompting store is not needed.
            self.store = None;
            self.pre_grant_store = false;
            self.store_generation = 0;
        }

        // Sequential prompts: events first, reminders only after the events completion. Even
        // when events alone authorize the week, ask for reminders if they are still undecided
        // so "Calendar & Reminders" is not silently half-granted.
        if kind == GrantKind::Events && !self.reminders_requested {
            self.issue_prompt(GrantKind::Reminders, false);
        }
    }

    fn refresh(&mut self, week: CalendarWeekRequest) {
        let status = self.backend.authorization_status();
        self.prune_revoked_grants();
        match status {
            CalendarAuthStatus::Authorized => {
                self.auth_trusted = true;
                self.published.publish(&self.sink, status);
            }
            // A revoke is unambiguous and always wins: a passive refresh that kept the old
            // Authorized state would render the empty week the revoked store now returns
            // instead of the permission prompt.
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled => {
                self.auth_trusted = false;
                self.trusted_grants.clear();
                self.published.publish(&self.sink, status);
                return;
            }
            // Only a stale NotDetermined read after a grant may keep fetching (REG-051);
            // without a grant there is nothing to load and no downgrade to publish.
            CalendarAuthStatus::NotDetermined if !self.auth_trusted => return,
            CalendarAuthStatus::NotDetermined => {}
        }
        self.set_desired_week(week);
        self.ensure_authorized_store();
        self.fetch(week);
    }

    fn fetch(&mut self, week: CalendarWeekRequest) {
        if let Some(store) = self.store.as_ref() {
            diag::event(Level::Info, "calendar.fetch")
                .field("week", format_args!("{week:?}"))
                .field("store_gen", self.store_generation)
                .field("trusted_events", self.trusted_grants.events)
                .field("trusted_reminders", self.trusted_grants.reminders)
                .emit();
            self.backend.fetch_week(store, week, self.trusted_grants);
        }
    }

    /// Creates the prompt store lazily; it is marked pre-grant while access is not granted.
    fn ensure_store(&mut self) {
        if self.store.is_some() {
            return;
        }
        self.store = Some(self.backend.create_store());
        self.store_generation += 1;
        self.pre_grant_store =
            self.backend.authorization_status() != CalendarAuthStatus::Authorized;
        diag::event(Level::Info, "calendar.store_created")
            .field("gen", self.store_generation)
            .field("pre_grant", self.pre_grant_store)
            .emit();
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
        self.store_generation += 1;
        self.pre_grant_store = false;
        diag::event(Level::Info, "calendar.store_recreated")
            .field("gen", self.store_generation)
            .emit();
    }
}

/// One worker thread plus its channel, shared by the macOS adapter and headless tests.
pub struct CalendarService<B: CalendarBackend + Send + 'static> {
    sink: EventSink,
    published: PublishedAuth,
    probe: StatusProbe,
    supported: bool,
    worker: Option<WorkerHandle>,
    factory: Option<BackendFactory<B>>,
    /// The week the UI currently wants, shared with the worker for background refreshes.
    desired: Arc<Mutex<CalendarWeekRequest>>,
}

struct WorkerHandle {
    tx: mpsc::Sender<CalendarWorkerMessage>,
    join: Option<std::thread::JoinHandle<()>>,
    exited: Arc<AtomicBool>,
}

impl<B: CalendarBackend + Send + 'static> CalendarService<B> {
    pub fn new(
        sink: EventSink,
        probe: StatusProbe,
        supported: bool,
        factory: impl FnOnce(mpsc::Sender<CalendarWorkerMessage>) -> B + Send + 'static,
    ) -> Self {
        Self {
            sink,
            published: PublishedAuth::new(),
            probe,
            supported,
            worker: None,
            factory: Some(Box::new(factory)),
            desired: Arc::new(Mutex::new(CalendarWeekRequest::Today)),
        }
    }

    /// Returns `true` only after the lazy background worker has been started.
    pub fn is_worker_started(&self) -> bool {
        self.worker.is_some()
    }

    /// First show: read TCC and start the worker only when access is already granted.
    pub fn init(&mut self) {
        let status = (self.probe)();
        diag::event(Level::Info, "calendar.init")
            .field("status", format_args!("{status:?}"))
            .emit();
        if status == CalendarAuthStatus::Authorized {
            self.ensure_worker_started();
        }
        self.published.publish(&self.sink, status);
    }

    /// Lightweight TCC re-read issued when the notch expands without access.
    pub fn recheck_auth(&mut self) {
        if self.worker.is_some() {
            self.send(CalendarWorkerMessage::Recheck);
            return;
        }
        let status = (self.probe)();
        diag::event(Level::Info, "calendar.recheck_light")
            .field("status", format_args!("{status:?}"))
            .emit();
        if status == CalendarAuthStatus::Authorized {
            self.ensure_worker_started();
            self.send(CalendarWorkerMessage::Recheck);
            return;
        }
        self.published.publish(&self.sink, status);
    }

    /// Handles the permission CTA. It can never be a dead press:
    /// - authorized: force-report and fetch the week now;
    /// - denied/unsupported: force-report Denied so the UI offers System Settings;
    /// - not determined: read TCC, then prompt (or fetch, if the grant just landed).
    pub fn request_access(&mut self) {
        let status = (self.probe)();
        diag::event(Level::Info, "calendar.request_access")
            .field("status", format_args!("{status:?}"))
            .emit();
        if status == CalendarAuthStatus::Authorized {
            self.ensure_worker_started();
            self.published.publish_force(&self.sink, status);
            self.set_desired(CalendarWeekRequest::Today);
            self.send(CalendarWorkerMessage::Refresh {
                week: CalendarWeekRequest::Today,
            });
            return;
        }
        if status == CalendarAuthStatus::Denied || !self.supported {
            self.published.publish_force(
                &self.sink,
                if self.supported {
                    status
                } else {
                    CalendarAuthStatus::Denied
                },
            );
            return;
        }
        self.ensure_worker_started();
        self.send(CalendarWorkerMessage::RequestAccess);
    }

    /// Requests one week; passive, never publishes a downgrade.
    pub fn refresh(&mut self, week: CalendarWeekRequest) {
        // Remember the target before it can race a store-change/recheck reconcile.
        self.set_desired(week);
        if self.worker.is_none() {
            if (self.probe)() == CalendarAuthStatus::Authorized {
                self.ensure_worker_started();
                self.send(CalendarWorkerMessage::Refresh { week });
            }
            return;
        }
        self.send(CalendarWorkerMessage::Refresh { week });
    }

    fn set_desired(&self, week: CalendarWeekRequest) {
        *self
            .desired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = week;
    }

    pub fn set_reminder_completed(&mut self, id: String, completed: bool) {
        if self.worker.is_none() {
            (self.sink)(PlatformEvent::CalendarReminderSaveFailed {
                id,
                reverted_completed: !completed,
            });
            return;
        }
        self.send(CalendarWorkerMessage::SetReminderCompleted { id, completed });
    }

    /// Tears down the worker, notification observer, and EventKit store.
    ///
    /// The join is bounded: an in-flight EventKit XPC fetch can take seconds, and quit runs on
    /// the AppKit main thread. Once the shutdown message is queued the worker owns no
    /// main-thread state, so a worker that does not exit within a few milliseconds is detached
    /// (its store and observer drop when the fetch returns) instead of blocking quit.
    pub fn shutdown(&mut self) {
        const SHUTDOWN_GRACE: Duration = Duration::from_millis(10);
        let Some(mut handle) = self.worker.take() else {
            return;
        };
        handle.tx.send(CalendarWorkerMessage::Shutdown).ok();
        let Some(join) = handle.join.take() else {
            return;
        };
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while !handle.exited.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_micros(250));
        }
        if handle.exited.load(Ordering::Acquire) {
            join.join().ok();
        }
        // Not exited: dropping `join` detaches the worker. It cannot touch the UI, and its
        // store/observer are released on the worker thread when the in-flight call returns.
    }

    fn send(&self, message: CalendarWorkerMessage) {
        let event =
            diag::event(Level::Info, "calendar.send").field("message", message_kind(&message));
        match &message {
            CalendarWorkerMessage::Refresh { week } => {
                event.field("week", format_args!("{week:?}")).emit();
            }
            CalendarWorkerMessage::GrantCompleted { kind, granted } => {
                event
                    .field("kind", format_args!("{kind:?}"))
                    .field("granted", *granted)
                    .emit();
            }
            CalendarWorkerMessage::SetReminderCompleted { id, completed } => {
                // Reminder identifiers name personal content; only the hash is written.
                event
                    .private("id", id)
                    .field("completed", *completed)
                    .emit();
            }
            CalendarWorkerMessage::Init
            | CalendarWorkerMessage::RequestAccess
            | CalendarWorkerMessage::Recheck
            | CalendarWorkerMessage::StoreChanged
            | CalendarWorkerMessage::Shutdown => event.emit(),
        }
        if let Some(worker) = &self.worker {
            worker.tx.send(message).ok();
        }
    }

    fn ensure_worker_started(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let Some(factory) = self.factory.take() else {
            return;
        };
        let (tx, rx) = mpsc::channel::<CalendarWorkerMessage>();
        let backend = factory(tx.clone());
        let published = self.published.clone();
        let sink = Arc::clone(&self.sink);
        let desired = Arc::clone(&self.desired);
        let exited = Arc::new(AtomicBool::new(false));
        let exited_worker = Arc::clone(&exited);
        let join = std::thread::Builder::new()
            .name("glance-eventkit".into())
            .spawn(move || {
                let worker = CalendarWorker::new(backend, published, sink, desired);
                run_calendar_worker(rx, worker);
                exited_worker.store(true, Ordering::Release);
            })
            .ok();
        if join.is_some() {
            self.worker = Some(WorkerHandle { tx, join, exited });
            diag::event(Level::Info, "calendar.worker_started").emit();
        }
    }
}

impl<B: CalendarBackend + Send + 'static> Drop for CalendarService<B> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The stable variant token logged by `calendar.send` (never `Debug`, which can carry IDs).
fn message_kind(message: &CalendarWorkerMessage) -> &'static str {
    match message {
        CalendarWorkerMessage::Init => "init",
        CalendarWorkerMessage::RequestAccess => "request_access",
        CalendarWorkerMessage::Refresh { .. } => "refresh",
        CalendarWorkerMessage::Recheck => "recheck",
        CalendarWorkerMessage::StoreChanged => "store_changed",
        CalendarWorkerMessage::GrantCompleted { .. } => "grant_completed",
        CalendarWorkerMessage::SetReminderCompleted { .. } => "set_reminder_completed",
        CalendarWorkerMessage::Shutdown => "shutdown",
    }
}

/// Drains one worker channel until shutdown. Store-change notifications are coalesced so a
/// burst of EventKit notifications causes one re-read, not one fetch per notification.
pub fn run_calendar_worker<B: CalendarBackend>(
    rx: mpsc::Receiver<CalendarWorkerMessage>,
    mut worker: CalendarWorker<B>,
) {
    const STORE_CHANGE_COALESCE_DELAY: Duration = Duration::from_millis(50);
    while let Ok(message) = rx.recv() {
        if message == CalendarWorkerMessage::StoreChanged {
            std::thread::sleep(STORE_CHANGE_COALESCE_DELAY);
            diag::event(Level::Info, "calendar.store_changed").emit();
            let mut deferred = Vec::new();
            while let Ok(next) = rx.try_recv() {
                match next {
                    CalendarWorkerMessage::Shutdown => return,
                    CalendarWorkerMessage::StoreChanged => {}
                    other => deferred.push(other),
                }
            }
            if !worker.handle(CalendarWorkerMessage::StoreChanged) {
                return;
            }
            for message in deferred {
                if !worker.handle(message) {
                    return;
                }
            }
            continue;
        }
        if !worker.handle(message) {
            return;
        }
    }
}
