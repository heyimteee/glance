//! Pure generation-fenced, cancellable main-thread deadline scheduler.
//!
//! Owns every deferred deadline, scope generation (fence) and deterministic execution order
//! without touching OS timers or spawning threads. A platform adapter (such as
//! `glance_macos::scheduler`) drives this model by arming a single run-loop timer for
//! [`MainThreadScheduler::next_deadline`] and draining due tasks with
//! [`MainThreadScheduler::begin_turn`] and [`MainThreadScheduler::pop_next_due`].
//!
//! Invariants:
//! - Ordering is earliest deadline first, with strict FIFO tie-breaking on equal deadlines.
//! - Cancelling a [`ScheduleToken`], cancelling a [`ScheduleKey`], or invalidating a
//!   [`ScheduleScope`] immediately drops the matching task payload(s) so closures and retained
//!   handles are released at once, and makes any stale token inert.
//! - Tasks scheduled re-entrantly from inside a firing callback — even with `Duration::ZERO` —
//!   never execute during the same turn; they wait for the next run-loop turn.
//! - When no live tasks remain, [`MainThreadScheduler::next_deadline`] returns `None` so the
//!   platform adapter disarms its timer and incurs zero idle wakes.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::time::Duration;

/// Logical lifetime owner for a group of scheduled tasks (for example, one Settings window).
///
/// Invalidating a scope bumps its [`Generation`] and immediately drops every pending task in
/// that scope so stale callbacks can never run after close or reopen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScheduleScope(u64);

impl ScheduleScope {
    /// Process-wide scope for one-shot work that is not tied to a transient window.
    pub const GLOBAL: Self = Self(0);

    /// Constructs a scope from a caller-chosen non-zero identifier.
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    /// Underlying numeric identifier for diagnostics.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Monotonic generation fence owned by a [`ScheduleScope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Generation(u64);

impl Generation {
    /// Initial generation of every scope before its first invalidation.
    pub const INITIAL: Self = Self(0);

    /// Underlying numeric value for diagnostics.
    pub const fn raw(self) -> u64 {
        self.0
    }

    const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// Static key for replaceable/coalescing tasks within a [`ScheduleScope`].
///
/// Scheduling a new task under the same `(scope, key)` cancels and immediately drops any
/// previously pending task with that key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScheduleKey(&'static str);

impl ScheduleKey {
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// Handle identifying one scheduled task instance under a specific scope and generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScheduleToken {
    id: u64,
    scope: ScheduleScope,
    generation: Generation,
}

impl ScheduleToken {
    /// Inert token that matches no scheduled task.
    pub const INERT: Self = Self {
        id: 0,
        scope: ScheduleScope::GLOBAL,
        generation: Generation::INITIAL,
    };

    pub const fn id(self) -> u64 {
        self.id
    }

    pub const fn scope(self) -> ScheduleScope {
        self.scope
    }

    pub const fn generation(self) -> Generation {
        self.generation
    }
}

/// Snapshot of the scheduler's sequence watermark at the start of one run-loop turn.
///
/// Passing this watermark to [`MainThreadScheduler::pop_next_due`] ensures that tasks
/// scheduled re-entrantly during the current turn (even with `Duration::ZERO`) wait for the
/// next turn instead of running synchronously in the same turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnWatermark(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeapEntry {
    deadline: Duration,
    seq: u64,
    id: u64,
    scope: ScheduleScope,
    generation: Generation,
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap: reverse `(deadline, seq)` so earliest deadline and lowest
        // sequence number pop first.
        other
            .deadline
            .cmp(&self.deadline)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct PendingTask<T> {
    scope: ScheduleScope,
    generation: Generation,
    key: Option<ScheduleKey>,
    payload: T,
}

/// Pure main-thread deadline scheduler generic over task payload `T`.
///
/// Time is injected as monotonic `Duration` values elapsed from an arbitrary epoch so every
/// invariant is deterministic and testable without sleeping.
pub struct MainThreadScheduler<T> {
    next_scope_id: u64,
    next_task_id: u64,
    next_seq: u64,
    last_now: Duration,
    scopes: HashMap<ScheduleScope, Generation>,
    tasks: HashMap<u64, PendingTask<T>>,
    keyed: HashMap<(ScheduleScope, ScheduleKey), u64>,
    heap: BinaryHeap<HeapEntry>,
}

impl<T> Default for MainThreadScheduler<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> MainThreadScheduler<T> {
    /// Creates an empty scheduler with zero pending tasks.
    pub fn new() -> Self {
        Self {
            next_scope_id: 1,
            next_task_id: 1,
            next_seq: 0,
            last_now: Duration::ZERO,
            scopes: HashMap::new(),
            tasks: HashMap::new(),
            keyed: HashMap::new(),
            heap: BinaryHeap::new(),
        }
    }

    /// Allocates a fresh unique non-global [`ScheduleScope`].
    pub fn alloc_scope(&mut self) -> ScheduleScope {
        let id = self.next_scope_id;
        self.next_scope_id = self.next_scope_id.wrapping_add(1).max(1);
        ScheduleScope(id)
    }

    /// Current generation fence of `scope`.
    pub fn scope_generation(&self, scope: ScheduleScope) -> Generation {
        self.scopes
            .get(&scope)
            .copied()
            .unwrap_or(Generation::INITIAL)
    }

    /// True when `generation` is still the active generation of `scope`.
    pub fn is_generation_current(&self, scope: ScheduleScope, generation: Generation) -> bool {
        self.scope_generation(scope) == generation
    }

    /// Schedules an anonymous task to run after `delay` from `now` under `scope`.
    ///
    /// A `Duration::ZERO` delay schedules for the next run-loop turn.
    pub fn schedule_after(
        &mut self,
        scope: ScheduleScope,
        now: Duration,
        delay: Duration,
        payload: T,
    ) -> ScheduleToken {
        self.insert_task(scope, None, now, delay, payload)
    }

    /// Schedules an anonymous task for the next run-loop turn (`Duration::ZERO`).
    pub fn schedule_next_turn(
        &mut self,
        scope: ScheduleScope,
        now: Duration,
        payload: T,
    ) -> ScheduleToken {
        self.insert_task(scope, None, now, Duration::ZERO, payload)
    }

    /// Schedules a keyed task under `(scope, key)` after `delay` from `now`.
    ///
    /// If another task is already pending under `(scope, key)`, that previous task is
    /// cancelled and dropped immediately before inserting the replacement.
    pub fn schedule_keyed_after(
        &mut self,
        scope: ScheduleScope,
        key: ScheduleKey,
        now: Duration,
        delay: Duration,
        payload: T,
    ) -> ScheduleToken {
        self.cancel_key(scope, key);
        self.insert_task(scope, Some(key), now, delay, payload)
    }

    /// Schedules a keyed task under `(scope, key)` for the next run-loop turn.
    pub fn schedule_keyed_next_turn(
        &mut self,
        scope: ScheduleScope,
        key: ScheduleKey,
        now: Duration,
        payload: T,
    ) -> ScheduleToken {
        self.schedule_keyed_after(scope, key, now, Duration::ZERO, payload)
    }

    /// Cancels one scheduled task by its [`ScheduleToken`], dropping its payload immediately.
    ///
    /// Returns `true` if the task was still pending and removed, `false` if it had already
    /// fired, been cancelled, or been invalidated by a scope generation bump.
    pub fn cancel(&mut self, token: ScheduleToken) -> bool {
        if token.id == 0 {
            return false;
        }
        let matches = self
            .tasks
            .get(&token.id)
            .is_some_and(|task| task.scope == token.scope && task.generation == token.generation);
        if !matches {
            return false;
        }
        if let Some(removed) = self.tasks.remove(&token.id) {
            if let Some(key) = removed.key
                && self.keyed.get(&(removed.scope, key)) == Some(&token.id)
            {
                self.keyed.remove(&(removed.scope, key));
            }
            self.compact_heap_if_needed();
            true
        } else {
            false
        }
    }

    /// Cancels the pending keyed task for `(scope, key)`, dropping its payload immediately.
    pub fn cancel_key(&mut self, scope: ScheduleScope, key: ScheduleKey) -> bool {
        let Some(id) = self.keyed.remove(&(scope, key)) else {
            return false;
        };
        let removed = self.tasks.remove(&id).is_some();
        self.compact_heap_if_needed();
        removed
    }

    /// Advances `scope`'s generation fence and immediately drops every pending task in `scope`.
    ///
    /// Returns the new generation. No task scheduled under any prior generation can ever fire.
    pub fn invalidate_scope(&mut self, scope: ScheduleScope) -> Generation {
        let next = self.scope_generation(scope).next();
        self.scopes.insert(scope, next);
        self.tasks.retain(|_, task| task.scope != scope);
        self.keyed.retain(|(task_scope, _), _| *task_scope != scope);
        self.compact_heap_if_needed();
        next
    }

    /// True if `token` still names a live pending task.
    pub fn has_pending(&self, token: ScheduleToken) -> bool {
        token.id != 0
            && self.tasks.get(&token.id).is_some_and(|task| {
                task.scope == token.scope
                    && task.generation == token.generation
                    && self.is_generation_current(task.scope, task.generation)
            })
    }

    /// True if `(scope, key)` currently has a live pending task.
    pub fn has_pending_key(&self, scope: ScheduleScope, key: ScheduleKey) -> bool {
        self.keyed
            .get(&(scope, key))
            .is_some_and(|id| self.tasks.contains_key(id))
    }

    /// True when zero live tasks are pending (the platform adapter should disarm its timer).
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Total number of live pending tasks across all scopes.
    pub fn pending_count(&self) -> usize {
        self.tasks.len()
    }

    /// Number of live pending tasks currently queued under `scope`.
    pub fn pending_count_in_scope(&self, scope: ScheduleScope) -> usize {
        self.tasks
            .values()
            .filter(|task| task.scope == scope)
            .count()
    }

    /// Earliest deadline among all live pending tasks, or `None` when idle.
    pub fn next_deadline(&mut self) -> Option<Duration> {
        self.prune_stale_head();
        self.heap.peek().map(|entry| entry.deadline)
    }

    /// Wait duration from `now` until the next live deadline, or `None` when idle.
    pub fn delay_until_next(&mut self, now: Duration) -> Option<Duration> {
        let now = self.advance_clock(now);
        self.next_deadline()
            .map(|deadline| deadline.saturating_sub(now))
    }

    /// Captures the turn watermark before draining due tasks for one run-loop turn.
    pub fn begin_turn(&self) -> TurnWatermark {
        TurnWatermark(self.next_seq)
    }

    /// Pops the next live task due at or before `now` that was scheduled before `watermark`.
    ///
    /// Drivers should call this in a loop, dropping any mutable borrow of the scheduler before
    /// executing the returned task so callbacks may re-entrantly schedule, cancel or
    /// invalidate scopes safely.
    pub fn pop_next_due(&mut self, now: Duration, watermark: TurnWatermark) -> Option<T> {
        let now = self.advance_clock(now);
        loop {
            self.prune_stale_head();
            let head = *self.heap.peek()?;
            if head.deadline > now || head.seq >= watermark.0 {
                return None;
            }
            let _ = self.heap.pop();
            let Some(task) = self.tasks.remove(&head.id) else {
                continue;
            };
            if let Some(key) = task.key
                && self.keyed.get(&(task.scope, key)) == Some(&head.id)
            {
                self.keyed.remove(&(task.scope, key));
            }
            if self.tasks.is_empty() {
                self.heap.clear();
            }
            if !self.is_generation_current(task.scope, task.generation) {
                continue;
            }
            return Some(task.payload);
        }
    }

    /// Drains every task due at or before `now` for one turn in deterministic order.
    pub fn drain_due(&mut self, now: Duration) -> Vec<T> {
        let watermark = self.begin_turn();
        let mut due = Vec::new();
        while let Some(task) = self.pop_next_due(now, watermark) {
            due.push(task);
        }
        due
    }

    fn insert_task(
        &mut self,
        scope: ScheduleScope,
        key: Option<ScheduleKey>,
        now: Duration,
        delay: Duration,
        payload: T,
    ) -> ScheduleToken {
        let now = self.advance_clock(now);
        let deadline = now.saturating_add(delay);
        let generation = self.scope_generation(scope);
        let id = self.next_task_id;
        self.next_task_id = self.next_task_id.wrapping_add(1).max(1);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);

        self.tasks.insert(
            id,
            PendingTask {
                scope,
                generation,
                key,
                payload,
            },
        );
        if let Some(key) = key {
            self.keyed.insert((scope, key), id);
        }
        self.heap.push(HeapEntry {
            deadline,
            seq,
            id,
            scope,
            generation,
        });

        ScheduleToken {
            id,
            scope,
            generation,
        }
    }

    fn advance_clock(&mut self, now: Duration) -> Duration {
        if now > self.last_now {
            self.last_now = now;
        }
        self.last_now
    }

    fn prune_stale_head(&mut self) {
        while let Some(head) = self.heap.peek() {
            let live = self.tasks.get(&head.id).is_some_and(|task| {
                task.scope == head.scope
                    && task.generation == head.generation
                    && self.is_generation_current(task.scope, task.generation)
            });
            if live {
                break;
            }
            let _ = self.heap.pop();
        }
    }

    fn compact_heap_if_needed(&mut self) {
        if self.tasks.is_empty() {
            self.heap.clear();
            return;
        }
        let limit = self.tasks.len().saturating_mul(4).max(64);
        if self.heap.len() > limit {
            let tasks = &self.tasks;
            let scopes = &self.scopes;
            self.heap.retain(|entry| {
                tasks.get(&entry.id).is_some_and(|task| {
                    let current = scopes
                        .get(&task.scope)
                        .copied()
                        .unwrap_or(Generation::INITIAL);
                    task.scope == entry.scope
                        && task.generation == entry.generation
                        && task.generation == current
                })
            });
        }
        self.prune_stale_head();
    }
}
