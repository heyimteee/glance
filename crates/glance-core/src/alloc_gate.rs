//! Conditional allocation counting (#120, audit 11-F2 / 06-F12).
//!
//! The shipped app used to install a counting global allocator unconditionally, so every
//! allocation paid several atomic read-modify-writes on shared cache lines to feed one
//! Settings readout that is almost always closed. This gate replaces it:
//!
//! - **OFF (the default, and the state whenever Settings is not showing Memory &
//!   Performance):** the global allocator in `glance-macos::alloc_gate` delegates straight
//!   to `std::alloc::System`. The only gate cost is one relaxed load of [`AllocGate::enabled`]
//!   per call - no `fetch_add`/`fetch_sub`, no counting-allocator accounting.
//! - **ON (exactly while Settings is visible on the Memory & Performance tab, or while a
//!   diagnostic RAII guard holds it):** the wrapper records into signed *session* counters.
//!
//! ## The alloc-off / free-on problem, and the session-delta solution
//!
//! The counting allocator keeps one process-global signed `LIVE` counter: `alloc` adds,
//! `dealloc` subtracts, unconditionally. Gating it naively corrupts it - an object
//! allocated while counting was OFF and freed while ON subtracts bytes that were never
//! added (skewing `live`, tags and big-block counts negative), and the mirror case leaks
//! phantom bytes. The Memory page displays exactly two heap-derived fields from the native
//! process snapshot: `heap.live` (the "Rust Heap" row) and, through
//! `Snapshot::unaccounted()`, `footprint - heap.live - gauges` (the "OS & Metal Runtime"
//! row and the "Unaccounted Δ since open" leak signal). Everything else the page shows
//! (footprint, peak, resident, CPU, fds, artwork/shelf gauges) is counting-independent.
//!
//! This module therefore never tries to maintain an absolute live counter across a gate
//! transition. While ON it maintains the signed **session delta**: allocations add, frees
//! subtract, and freeing a pre-enable allocation legitimately drives the delta negative -
//! no unsigned underflow is possible because the counter is `i64`. Absolute heap while the
//! page is open is `baseline + delta`, where `baseline` is seeded once per session by the
//! sampler from `malloc_zone_statistics` default-zone `size_in_use` (see the telemetry sampler in
//! `glance-macos::memory`): `baseline = zone_live - delta_now`,
//! so `baseline + delta_now == zone_live` at the seed instant regardless of what happened
//! before the gate opened, and afterwards the window tracks Rust allocation traffic
//! exactly. Non-Rust malloc growth during the session stays in "unaccounted", where the
//! page's leak signal expects it. The zone figure also covers non-Rust default-zone malloc
//! live at the enable instant, so the Rust Heap / OS Runtime split carries that one-time
//! attribution offset; the displayed total (footprint) and the since-open delta are exact.
//!
//! Transitions are single-writer in practice (Settings state changes on the main thread);
//! a mutex serialises the rare enable/disable itself. The hot allocator path never locks:
//! it only loads `enabled` and, when ON, updates relaxed counters.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use crate::platform::SettingsTab;

/// One counting session's counters, frozen at the moment of the snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocCountingSnapshot {
    /// Whether counting was enabled when the snapshot was taken.
    pub enabled: bool,
    /// Session number: 0 before the first enable, incremented on every OFF -> ON.
    pub epoch: u64,
    /// Signed net bytes allocated minus freed since enable. Negative values are pre-enable
    /// allocations freed during the session.
    pub live_delta_bytes: i64,
    /// Successful allocations (including successful reallocs) since enable.
    pub allocations: u64,
    /// High-water mark of [`Self::live_delta_bytes`] within this session.
    pub peak_delta_bytes: i64,
    /// Absolute live heap bytes (`baseline + delta`) when a baseline has been seeded for
    /// this session, else `None`.
    pub heap_live_bytes: Option<u64>,
}

fn clamped_i64(size: usize) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

/// The gate for one allocator counting domain. The process-global instance backs the app's
/// global allocator; tests construct isolated instances.
pub struct AllocGate {
    enabled: AtomicBool,
    epoch: AtomicU64,
    live_delta: AtomicI64,
    allocations: AtomicU64,
    peak_delta: AtomicI64,
    baseline: AtomicI64,
    baseline_epoch: AtomicU64,
    transition_lock: Mutex<()>,
}

impl AllocGate {
    /// A gate in the OFF state with zeroed counters (the launch state).
    pub const fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            live_delta: AtomicI64::new(0),
            allocations: AtomicU64::new(0),
            peak_delta: AtomicI64::new(0),
            baseline: AtomicI64::new(0),
            baseline_epoch: AtomicU64::new(0),
            transition_lock: Mutex::new(()),
        }
    }

    /// The one relaxed load the allocator pays while counting is OFF.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Turns counting on or off. Returns whether the state changed. Enabling an already-on
    /// gate is a no-op (the session and its baseline survive); a genuine OFF -> ON starts a
    /// fresh session: counters reset, stale baseline dropped, epoch bumped.
    pub fn set_enabled(&self, on: bool) -> bool {
        let _lock = self
            .transition_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.enabled.load(Ordering::Relaxed) == on {
            return false;
        }
        if on {
            self.live_delta.store(0, Ordering::Relaxed);
            self.allocations.store(0, Ordering::Relaxed);
            self.peak_delta.store(0, Ordering::Relaxed);
            self.baseline.store(0, Ordering::Relaxed);
            self.baseline_epoch.store(0, Ordering::Relaxed);
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.enabled.store(on, Ordering::Release);
        true
    }

    /// Records one successful allocation. No-op (one relaxed load) while OFF.
    pub fn record_alloc(&self, size: usize) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let size = clamped_i64(size);
        let live = self.live_delta.fetch_add(size, Ordering::Relaxed) + size;
        self.allocations.fetch_add(1, Ordering::Relaxed);
        if live > self.peak_delta.load(Ordering::Relaxed) {
            self.peak_delta.fetch_max(live, Ordering::Relaxed);
        }
    }

    /// Records one zeroed allocation, counted exactly like [`Self::record_alloc`].
    pub fn record_alloc_zeroed(&self, size: usize) {
        self.record_alloc(size);
    }

    /// Records one free. Freeing an allocation made while OFF subtracts from the signed
    /// session delta; it can go negative but never wraps or underflows.
    pub fn record_dealloc(&self, size: usize) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.live_delta
            .fetch_sub(clamped_i64(size), Ordering::Relaxed);
    }

    /// Records one successful realloc from `old_size` to `new_size`. A failed realloc must
    /// not be recorded (the old block is still live); the allocator wrapper owns that check.
    pub fn record_realloc(&self, old_size: usize, new_size: usize) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let delta = clamped_i64(new_size).saturating_sub(clamped_i64(old_size));
        let live = self.live_delta.fetch_add(delta, Ordering::Relaxed) + delta;
        self.allocations.fetch_add(1, Ordering::Relaxed);
        if live > self.peak_delta.load(Ordering::Relaxed) {
            self.peak_delta.fetch_max(live, Ordering::Relaxed);
        }
    }

    /// Seeds this session's baseline from the allocator zone's live bytes at this instant:
    /// `baseline = zone_live - delta_now`, so `baseline + delta_now == zone_live`. Returns
    /// false while OFF, before the first enable, or when this session is already seeded.
    pub fn seed_baseline(&self, zone_live_bytes: u64) -> bool {
        if !self.enabled.load(Ordering::Relaxed) {
            return false;
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch == 0 || self.baseline_epoch.load(Ordering::Acquire) == epoch {
            return false;
        }
        let delta = self.live_delta.load(Ordering::Relaxed);
        let zone = i64::try_from(zone_live_bytes).unwrap_or(i64::MAX);
        let baseline = zone.saturating_sub(delta).max(0);
        // Publish the value before the epoch: a reader that observes `baseline_epoch`
        // also observes the baseline stored for it.
        self.baseline.store(baseline, Ordering::Relaxed);
        self.baseline_epoch
            .compare_exchange(0, epoch, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    }

    /// Absolute live heap bytes for this session once seeded (`baseline + delta`, clamped
    /// at zero), else `None`. After the gate turns OFF the frozen session value remains
    /// readable until the next enable resets it.
    pub fn heap_live_bytes(&self) -> Option<u64> {
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch == 0 || self.baseline_epoch.load(Ordering::Acquire) != epoch {
            return None;
        }
        let live = self
            .baseline
            .load(Ordering::Relaxed)
            .saturating_add(self.live_delta.load(Ordering::Relaxed));
        Some(live.max(0) as u64)
    }

    /// A consistent-enough copy of the current counters for display and tests.
    pub fn snapshot(&self) -> AllocCountingSnapshot {
        AllocCountingSnapshot {
            enabled: self.enabled.load(Ordering::Relaxed),
            epoch: self.epoch.load(Ordering::Relaxed),
            live_delta_bytes: self.live_delta.load(Ordering::Relaxed),
            allocations: self.allocations.load(Ordering::Relaxed),
            peak_delta_bytes: self.peak_delta.load(Ordering::Relaxed),
            heap_live_bytes: self.heap_live_bytes(),
        }
    }
}

impl Default for AllocGate {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII counting enable for diagnostic and gate probes: enables on creation and restores
/// the previously observed state on drop, so nested guards compose.
pub struct AllocCountingGuard<'a> {
    gate: &'a AllocGate,
    previous: bool,
}

impl<'a> AllocCountingGuard<'a> {
    /// Enables counting on `gate` until the guard is dropped.
    pub fn enable_on(gate: &'a AllocGate) -> Self {
        let previous = gate.is_enabled();
        gate.set_enabled(true);
        Self { gate, previous }
    }
}

impl Drop for AllocCountingGuard<'_> {
    fn drop(&mut self) {
        self.gate.set_enabled(self.previous);
    }
}

/// The Settings visibility predicate for allocator counting: exactly while the Settings
/// window is showing the Memory & Performance tab (`visible && tab == MemoryAndPerformance`,
/// the same condition as `SettingsModel::should_poll_telemetry`).
pub const fn counting_active_for_settings(visible: bool, tab: SettingsTab) -> bool {
    visible && matches!(tab, SettingsTab::MemoryAndPerformance)
}

static GLOBAL_GATE: AllocGate = AllocGate::new();

/// The process-global gate the app's global allocator records into.
pub const fn global_gate() -> &'static AllocGate {
    &GLOBAL_GATE
}

/// Whether allocation counting is currently enabled (OFF at launch).
pub fn is_alloc_counting_enabled() -> bool {
    GLOBAL_GATE.is_enabled()
}

/// Enables or disables allocation counting. Returns whether the state changed. Turning ON
/// starts a fresh counting session; turning OFF freezes the counters.
pub fn set_alloc_counting_enabled(on: bool) -> bool {
    GLOBAL_GATE.set_enabled(on)
}

/// Enables process-global counting until the returned guard is dropped.
pub fn enable_alloc_counting_guard() -> AllocCountingGuard<'static> {
    AllocCountingGuard::enable_on(&GLOBAL_GATE)
}

/// Seeds the global session baseline from allocator-zone live bytes (see
/// [`AllocGate::seed_baseline`]).
pub fn seed_alloc_counting_baseline(zone_live_bytes: u64) -> bool {
    GLOBAL_GATE.seed_baseline(zone_live_bytes)
}

/// Absolute live heap bytes for the current global session, once seeded.
pub fn gated_heap_live_bytes() -> Option<u64> {
    GLOBAL_GATE.heap_live_bytes()
}

/// A snapshot of the global gate's counters.
pub fn alloc_counting_snapshot() -> AllocCountingSnapshot {
    GLOBAL_GATE.snapshot()
}
