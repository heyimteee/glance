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
//! - One [`CalendarShared`] cell owns the authorization truth, the desired absolute week and
//!   its monotonic request generation, and the in-flight query for both service and worker.
//! - A passive status read is published only when it actually changed.
//! - A recheck reads authorization status only; it never fetches a week.
//! - A user-initiated request always reports the current status and always fetches when
//!   authorized, so a click can never be a silent no-op after a cached/stale state.
//! - A passive refresh can upgrade to authorized, and always publishes a Denied downgrade;
//!   only a stale `NotDetermined` read never downgrades a granted state.
//! - Any authorization arriving after a prompt replaces the pre-grant store, because
//!   EventKit stores used before a grant do not see calendar data until they are reset.
//! - Sequential prompts: events first, reminders only from the events completion. A completion
//!   always clears its own in-flight latch, and a later explicit request re-arms.
//! - Store changes are forwarded to the core state machine; the worker never fetches through
//!   a private store-change path.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::calendar::{CalendarAuthStatus, CalendarWeekRequest, CalendarWeekSnapshot};
use crate::diag::{self, Level};
use crate::platform::PlatformEvent;
use crate::worker::{WorkerConfig, WorkerHandle};

/// Bounded grace for calendar worker teardown (#116, formerly the hand-rolled
/// `exited`-flag poll): an in-flight EventKit fetch is detached after this window
/// instead of blocking quit on the main thread.
const CALENDAR_WORKER_SHUTDOWN_GRACE: Duration = Duration::from_millis(10);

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
    /// Load one week for the request generation set in [`CalendarShared`].
    Refresh {
        week: CalendarWeekRequest,
        generation: u64,
    },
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

/// A fetched week returned by a backend for generation gating in the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedWeek {
    pub snapshot: CalendarWeekSnapshot,
    pub now_epoch_secs: i64,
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
    /// Kept as the publish-through-sink seam for driver-agnostic fakes. Backends that return
    /// [`Self::fetch_week_result`] let the worker drop stale generations before publishing.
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

    /// Returns a fetched week to the worker instead of publishing it directly, so the worker
    /// can discard a response whose generation is no longer the latest desired week.
    fn fetch_week_result(
        &mut self,
        store: &Self::Store,
        week: CalendarWeekRequest,
        trusted: TrustedCalendarGrants,
    ) -> Option<FetchedWeek> {
        self.fetch_week(store, week, trusted);
        None
    }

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

/// The desired week and its monotonic request generation.
///
/// `request` is absolute (`WeekStart`) as soon as the platform has resolved the week; the
/// generation makes latest-wins coalescing explicit so out-of-order responses can be dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesiredWeek {
    pub request: CalendarWeekRequest,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InFlightQuery {
    generation: u64,
    week: CalendarWeekRequest,
}

#[derive(Debug)]
struct SharedInner {
    /// Single authorization truth shared by service, worker, and backend observations.
    auth_status: Option<CalendarAuthStatus>,
    /// True when a prompt completion granted access in this process (stored with the truth so
    /// a stale `NotDetermined` TCC read cannot downgrade an applied grant).
    auth_trusted: bool,
    /// Per-entity trusted grants from prompt completions in this process.
    trusted_grants: TrustedCalendarGrants,
    desired: DesiredWeek,
    in_flight: Option<InFlightQuery>,
}

/// One owner for the calendar service's auth truth, desired absolute week + generation, and
/// in-flight query. Shared by [`CalendarService`] (main thread) and [`CalendarWorker`].
#[derive(Clone, Debug)]
pub struct CalendarShared {
    inner: Arc<Mutex<SharedInner>>,
}

impl Default for CalendarShared {
    fn default() -> Self {
        Self::new()
    }
}

impl CalendarShared {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SharedInner {
                auth_status: None,
                auth_trusted: false,
                trusted_grants: TrustedCalendarGrants::default(),
                desired: DesiredWeek {
                    request: CalendarWeekRequest::Today,
                    generation: 0,
                },
                in_flight: None,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SharedInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The single current authorization truth (`None` before any observation).
    pub fn auth_status(&self) -> Option<CalendarAuthStatus> {
        self.lock().auth_status
    }

    /// The desired absolute week and its current request generation.
    pub fn desired(&self) -> DesiredWeek {
        self.lock().desired
    }

    pub fn desired_week(&self) -> CalendarWeekRequest {
        self.lock().desired.request
    }

    pub fn request_generation(&self) -> u64 {
        self.lock().desired.generation
    }

    /// Records a new desired week and bumps the monotonic request generation.
    pub fn request_week(&self, week: CalendarWeekRequest) -> u64 {
        let mut inner = self.lock();
        inner.desired.generation = inner.desired.generation.wrapping_add(1);
        inner.desired.request = week;
        inner.desired.generation
    }

    fn is_in_flight_for(&self, week: CalendarWeekRequest) -> bool {
        self.lock()
            .in_flight
            .is_some_and(|in_flight| in_flight.week == week)
    }

    fn begin_fetch(&self, generation: u64, week: CalendarWeekRequest) -> bool {
        let mut inner = self.lock();
        if inner.desired.generation != generation {
            return false;
        }
        inner.in_flight = Some(InFlightQuery { generation, week });
        true
    }

    fn finish_fetch(&self, generation: u64) {
        let mut inner = self.lock();
        if inner
            .in_flight
            .is_some_and(|in_flight| in_flight.generation == generation)
        {
            inner.in_flight = None;
        }
    }

    fn is_latest_generation(&self, generation: u64) -> bool {
        self.lock().desired.generation == generation
    }

    fn pin_loaded_week(&self, generation: u64, week_start_epoch_secs: i64) {
        let mut inner = self.lock();
        if inner.desired.generation == generation
            && !matches!(inner.desired.request, CalendarWeekRequest::WeekStart(_))
        {
            inner.desired.request = CalendarWeekRequest::WeekStart(week_start_epoch_secs);
        }
    }

    fn trusted(&self) -> bool {
        self.lock().auth_trusted
    }

    fn set_trusted(&self, trusted: bool) {
        self.lock().auth_trusted = trusted;
    }

    fn trusted_grants(&self) -> TrustedCalendarGrants {
        self.lock().trusted_grants
    }

    fn set_trusted_grants(&self, grants: TrustedCalendarGrants) {
        self.lock().trusted_grants = grants;
    }

    fn clear_trusted_grants(&self) {
        self.lock().trusted_grants = TrustedCalendarGrants::default();
    }

    /// Updates the single authorization truth and publishes only a real transition unless
    /// `force` is set (explicit user actions). `Disabled` is never published.
    fn publish_status(&self, sink: &EventSink, status: CalendarAuthStatus, force: bool) -> bool {
        if status == CalendarAuthStatus::Disabled {
            return false;
        }
        let changed = {
            let mut inner = self.lock();
            let changed = inner.auth_status != Some(status);
            if !changed && !force {
                return false;
            }
            inner.auth_status = Some(status);
            changed
        };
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
    shared: CalendarShared,
    sink: EventSink,
    store: Option<B::Store>,
    /// The current store was created before authorization and must be reset before use.
    pre_grant_store: bool,
    events_requested: bool,
    reminders_requested: bool,
    store_generation: u64,
}

impl<B: CalendarBackend> CalendarWorker<B> {
    pub fn new(backend: B, shared: CalendarShared, sink: EventSink) -> Self {
        Self {
            backend,
            shared,
            sink,
            store: None,
            pre_grant_store: false,
            events_requested: false,
            reminders_requested: false,
            store_generation: 0,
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

    /// Monotonic id of the store currently owned by the worker (0 = none yet).
    pub const fn store_generation(&self) -> u64 {
        self.store_generation
    }

    /// Per-entity grants currently trusted from prompt completions in this process.
    pub fn trusted_grants(&self) -> TrustedCalendarGrants {
        self.shared.trusted_grants()
    }

    /// Handles one message. Returns `false` when the worker should exit.
    pub fn handle(&mut self, message: CalendarWorkerMessage) -> bool {
        match message {
            CalendarWorkerMessage::Init | CalendarWorkerMessage::Recheck => {
                self.reconcile_auth();
            }
            CalendarWorkerMessage::StoreChanged => self.on_store_changed(),
            CalendarWorkerMessage::RequestAccess => self.request_access(),
            CalendarWorkerMessage::GrantCompleted { kind, granted } => {
                self.on_grant_completed(kind, granted);
            }
            CalendarWorkerMessage::Refresh { week, generation } => {
                self.refresh(week, generation);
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
    /// `Disabled`), keeping the trusted grant state consistent if all grants were revoked.
    fn prune_revoked_grants(&mut self) {
        let mut grants = self.shared.trusted_grants();
        let had_trusted = grants.any();
        if matches!(
            self.backend.entity_status(GrantKind::Events),
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled
        ) {
            grants.events = false;
        }
        if matches!(
            self.backend.entity_status(GrantKind::Reminders),
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled
        ) {
            grants.reminders = false;
        }
        self.shared.set_trusted_grants(grants);
        if had_trusted && !grants.any() {
            self.shared.set_trusted(false);
        }
    }

    /// Re-reads TCC only after init, a recheck or a grant settle. Never fetches a week:
    /// authorization changes flow to the core state machine, which owns refresh dispatch.
    fn reconcile_auth(&mut self) {
        let status = self.backend.authorization_status();
        self.prune_revoked_grants();
        diag::event(Level::Info, "calendar.recheck")
            .field("status", format_args!("{status:?}"))
            .field("trusted", self.shared.trusted())
            .field("store_gen", self.store_generation)
            .emit();
        if status == CalendarAuthStatus::Authorized {
            self.shared.set_trusted(true);
        } else if status == CalendarAuthStatus::Denied || status == CalendarAuthStatus::Disabled {
            self.shared.set_trusted(false);
            self.shared.clear_trusted_grants();
        }
        // Never publish a passive downgrade of a grant this run already applied.
        if !(self.shared.trusted() && status == CalendarAuthStatus::NotDetermined) {
            self.shared.publish_status(&self.sink, status, false);
        }
    }

    /// Forwards a coalesced store change to the core state machine. The core owns the
    /// displayed week and dispatches one refresh; the worker has no private fetch path here.
    fn on_store_changed(&mut self) {
        (self.sink)(PlatformEvent::CalendarStoreChanged);
    }

    /// Explicit user request: always report status, then fetch (already granted), prompt,
    /// or leave the denied state for the UI to explain. Never a silent no-op.
    fn request_access(&mut self) {
        let status = self.backend.authorization_status();
        self.prune_revoked_grants();
        diag::event(Level::Info, "calendar.access_requested")
            .field("status", format_args!("{status:?}"))
            .field("trusted", self.shared.trusted())
            .field("events_latched", self.events_requested)
            .field("reminders_latched", self.reminders_requested)
            .emit();
        // Force the transition even when the status is unchanged: the machine may have missed
        // the last event, and a silent click is the stuck-CTA bug.
        let effective_status =
            if self.shared.trusted() && status == CalendarAuthStatus::NotDetermined {
                CalendarAuthStatus::Authorized
            } else {
                status
            };
        self.shared
            .publish_status(&self.sink, effective_status, true);
        match status {
            CalendarAuthStatus::Authorized => {
                self.shared.set_trusted(true);
                self.events_requested = false;
                self.reminders_requested = false;
                self.request_and_fetch(CalendarWeekRequest::Today);
            }
            CalendarAuthStatus::NotDetermined => {
                if self.shared.trusted() {
                    // The user already allowed; this click asks for data, not another prompt.
                    self.request_and_fetch(CalendarWeekRequest::Today);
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
                self.shared.set_trusted(false);
                self.shared.clear_trusted_grants();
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
        let mut grants = self.shared.trusted_grants();
        if granted {
            grants.grant(kind);
        } else {
            grants.clear_entity(kind);
        }
        self.shared.set_trusted_grants(grants);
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
        } else if observed == CalendarAuthStatus::NotDetermined
            && self.shared.trusted_grants().any()
        {
            // The other entity was already granted in this process while TCC caches
            // NotDetermined; denying this prompt must not downgrade that grant.
            CalendarAuthStatus::Authorized
        } else {
            self.backend.wait_for_settled_status()
        };
        if status == CalendarAuthStatus::Denied || status == CalendarAuthStatus::Disabled {
            self.shared.clear_trusted_grants();
        }
        self.shared
            .set_trusted(status == CalendarAuthStatus::Authorized);
        diag::event(Level::Info, "calendar.grant")
            .field("kind", format_args!("{kind:?}"))
            .field("granted", granted)
            .field("observed", format_args!("{observed:?}"))
            .field("applied", format_args!("{status:?}"))
            .emit();
        self.shared.publish_status(&self.sink, status, false);
        match kind {
            GrantKind::Events => self.events_requested = false,
            GrantKind::Reminders => self.reminders_requested = false,
        }

        // A store that existed before the prompt does not see the granted data.
        if status == CalendarAuthStatus::Authorized {
            let generation = self.shared.request_week(CalendarWeekRequest::Today);
            self.recreate_store();
            self.fetch(CalendarWeekRequest::Today, generation);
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

    fn request_and_fetch(&mut self, week: CalendarWeekRequest) {
        let generation = self.shared.request_week(week);
        self.ensure_authorized_store();
        self.fetch(week, generation);
    }

    fn refresh(&mut self, week: CalendarWeekRequest, generation: u64) {
        let status = self.backend.authorization_status();
        self.prune_revoked_grants();
        match status {
            CalendarAuthStatus::Authorized => {
                self.shared.set_trusted(true);
                self.shared.publish_status(&self.sink, status, false);
            }
            // A revoke is unambiguous and always wins: a passive refresh that kept the old
            // Authorized state would render the empty week the revoked store now returns
            // instead of the permission prompt.
            CalendarAuthStatus::Denied | CalendarAuthStatus::Disabled => {
                self.shared.set_trusted(false);
                self.shared.clear_trusted_grants();
                self.shared.publish_status(&self.sink, status, false);
                return;
            }
            // Only a stale NotDetermined read after a grant may keep fetching (REG-051);
            // without a grant there is nothing to load and no downgrade to publish.
            CalendarAuthStatus::NotDetermined if !self.shared.trusted() => return,
            CalendarAuthStatus::NotDetermined => {}
        }
        if !self.shared.is_latest_generation(generation) {
            diag::event(Level::Info, "calendar.query_dropped")
                .field("generation", generation)
                .field("latest_generation", self.shared.request_generation())
                .field("reason", "stale_request")
                .emit();
            return;
        }
        self.ensure_authorized_store();
        self.fetch(week, generation);
    }

    fn fetch(&mut self, week: CalendarWeekRequest, generation: u64) {
        if self.store.is_none() {
            return;
        }
        if !self.shared.begin_fetch(generation, week) {
            diag::event(Level::Info, "calendar.query_dropped")
                .field("generation", generation)
                .field("latest_generation", self.shared.request_generation())
                .field("reason", "stale_request")
                .emit();
            return;
        }
        diag::event(Level::Info, "calendar.fetch")
            .field("week", format_args!("{week:?}"))
            .field("generation", generation)
            .field("store_gen", self.store_generation)
            .field("trusted_events", self.shared.trusted_grants().events)
            .field("trusted_reminders", self.shared.trusted_grants().reminders)
            .emit();
        let trusted = self.shared.trusted_grants();
        let result = {
            let Some(store) = self.store.as_ref() else {
                self.shared.finish_fetch(generation);
                return;
            };
            self.backend.fetch_week_result(store, week, trusted)
        };
        self.shared.finish_fetch(generation);
        let Some(fetched) = result else {
            // Legacy publish-through-sink backend already emitted its snapshot.
            return;
        };
        if !self.shared.is_latest_generation(generation) {
            diag::event(Level::Info, "calendar.query_dropped")
                .field("generation", generation)
                .field("latest_generation", self.shared.request_generation())
                .field("reason", "stale_generation")
                .emit();
            return;
        }
        self.shared
            .pin_loaded_week(generation, fetched.snapshot.week_start_epoch_secs());
        (self.sink)(PlatformEvent::CalendarUpdated {
            snapshot: fetched.snapshot,
            now_epoch_secs: fetched.now_epoch_secs,
        });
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
    shared: CalendarShared,
    probe: StatusProbe,
    supported: bool,
    worker: Option<CalendarWorkerHandle>,
    factory: Option<BackendFactory<B>>,
}

struct CalendarWorkerHandle {
    tx: mpsc::Sender<CalendarWorkerMessage>,
    worker: WorkerHandle,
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
            shared: CalendarShared::new(),
            probe,
            supported,
            worker: None,
            factory: Some(Box::new(factory)),
        }
    }

    /// The single authorization truth owned by this service.
    pub fn auth_status(&self) -> Option<CalendarAuthStatus> {
        self.shared.auth_status()
    }

    /// The desired absolute week and its monotonic request generation.
    pub fn desired(&self) -> DesiredWeek {
        self.shared.desired()
    }

    pub fn desired_week(&self) -> CalendarWeekRequest {
        self.shared.desired_week()
    }

    pub fn request_generation(&self) -> u64 {
        self.shared.request_generation()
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
        self.shared.publish_status(&self.sink, status, false);
    }

    /// Lightweight TCC re-read issued when the notch expands without access or Settings
    /// rechecks authorization. Reads authorization status only and never fetches a week.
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
        self.shared.publish_status(&self.sink, status, false);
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
            self.shared.publish_status(&self.sink, status, true);
            let generation = self.shared.request_week(CalendarWeekRequest::Today);
            self.send(CalendarWorkerMessage::Refresh {
                week: CalendarWeekRequest::Today,
                generation,
            });
            return;
        }
        if status == CalendarAuthStatus::Denied || !self.supported {
            self.shared.publish_status(
                &self.sink,
                if self.supported {
                    status
                } else {
                    CalendarAuthStatus::Denied
                },
                true,
            );
            return;
        }
        self.ensure_worker_started();
        self.send(CalendarWorkerMessage::RequestAccess);
    }

    /// Requests one week with latest-wins generation coalescing and in-flight deduplication.
    pub fn refresh(&mut self, week: CalendarWeekRequest) {
        if self.shared.is_in_flight_for(week) {
            diag::event(Level::Info, "calendar.query")
                .field("week", format_args!("{week:?}"))
                .field("generation", self.shared.request_generation())
                .field("coalesced", true)
                .emit();
            return;
        }
        let generation = self.shared.request_week(week);
        diag::event(Level::Info, "calendar.query")
            .field("week", format_args!("{week:?}"))
            .field("generation", generation)
            .field("coalesced", false)
            .emit();
        if self.worker.is_none() {
            if (self.probe)() == CalendarAuthStatus::Authorized {
                self.ensure_worker_started();
                self.send(CalendarWorkerMessage::Refresh { week, generation });
            }
            return;
        }
        self.send(CalendarWorkerMessage::Refresh { week, generation });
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
        let Some(mut handle) = self.worker.take() else {
            return;
        };
        handle.tx.send(CalendarWorkerMessage::Shutdown).ok();
        // Bounded by `CALENDAR_WORKER_SHUTDOWN_GRACE`: if an in-flight fetch does not
        // return in time the worker thread is detached (it cannot touch the UI, and its
        // store/observer are released on the worker thread when the call returns).
        let _ = handle.worker.stop(CALENDAR_WORKER_SHUTDOWN_GRACE);
    }

    fn send(&self, message: CalendarWorkerMessage) {
        let event =
            diag::event(Level::Info, "calendar.send").field("message", message_kind(&message));
        match &message {
            CalendarWorkerMessage::Refresh { week, generation } => {
                event
                    .field("week", format_args!("{week:?}"))
                    .field("generation", *generation)
                    .emit();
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
        let shared = self.shared.clone();
        let sink = Arc::clone(&self.sink);
        let worker = WorkerHandle::spawn(
            WorkerConfig::new("glance-eventkit")
                .with_shutdown_grace(CALENDAR_WORKER_SHUTDOWN_GRACE),
            move |_token| {
                let worker = CalendarWorker::new(backend, shared, sink);
                run_calendar_worker(rx, worker);
            },
        )
        .ok();
        if let Some(worker) = worker {
            self.worker = Some(CalendarWorkerHandle { tx, worker });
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
