//! Conditional allocator counting (#120): counting is OFF by default, turns on only while
//! Settings shows Memory & Performance, and a free of an allocation made while counting was
//! OFF must never underflow the session counters.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use glance_core::alloc_gate::{
    AllocCountingGuard, AllocGate, gated_heap_live_bytes, global_gate, is_alloc_counting_enabled,
    seed_alloc_counting_baseline, set_alloc_counting_enabled,
};
use glance_core::config::AppConfig;
use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsSession;

/// Serialises every test that touches the process-global gate. Instance-gate tests do not
/// take it and run in parallel freely.
static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn counting_is_off_by_default_and_records_nothing_while_off() {
    let gate = AllocGate::new();
    assert!(!gate.is_enabled(), "a fresh gate starts OFF");
    assert_eq!(gate.heap_live_bytes(), None);
    gate.record_alloc(512);
    gate.record_alloc_zeroed(256);
    gate.record_dealloc(512);
    gate.record_realloc(256, 1024);
    let snap = gate.snapshot();
    assert!(!snap.enabled);
    assert_eq!(
        snap.live_delta_bytes, 0,
        "OFF traffic must not move any counter"
    );
    assert_eq!(snap.allocations, 0);
    assert_eq!(snap.peak_delta_bytes, 0);
    assert_eq!(gate.heap_live_bytes(), None);
}

#[test]
fn enabled_gate_counts_alloc_free_and_realloc_accurately() {
    let gate = AllocGate::new();
    assert!(gate.set_enabled(true), "false -> true is a change");
    assert!(gate.is_enabled());
    assert!(!gate.set_enabled(true), "enabling twice is not a change");

    gate.record_alloc(100);
    gate.record_alloc_zeroed(50);
    let snap = gate.snapshot();
    assert_eq!(snap.live_delta_bytes, 150);
    assert_eq!(snap.allocations, 2);
    assert_eq!(snap.peak_delta_bytes, 150);

    gate.record_dealloc(100);
    let snap = gate.snapshot();
    assert_eq!(snap.live_delta_bytes, 50);
    assert_eq!(snap.peak_delta_bytes, 150, "peak keeps the high-water mark");

    gate.record_realloc(50, 30);
    let snap = gate.snapshot();
    assert_eq!(snap.live_delta_bytes, 30);
    assert_eq!(
        snap.allocations, 3,
        "a successful realloc counts as an allocation"
    );

    gate.record_realloc(30, 200);
    assert_eq!(gate.snapshot().live_delta_bytes, 200);
}

#[test]
fn turning_off_freezes_counters_immediately() {
    let gate = AllocGate::new();
    gate.set_enabled(true);
    gate.record_alloc(64);
    assert!(gate.set_enabled(false), "true -> false is a change");
    assert!(!gate.set_enabled(false));
    gate.record_alloc(4096);
    gate.record_dealloc(64);
    let snap = gate.snapshot();
    assert_eq!(
        snap.live_delta_bytes, 64,
        "traffic while OFF changes nothing"
    );
    assert_eq!(snap.allocations, 1);
}

// REG-T120-1: freeing an allocation made while counting was OFF (alloc-off/free-on) made the
// session delta go negative relative to session start; the seeded absolute heap must stay
// exact instead of wrapping or clamping away the session's own allocations.
#[test]
fn freeing_pre_enable_allocations_never_underflows_seeded_heap() {
    let gate = AllocGate::new();
    // 10_000 bytes live before anyone enables counting; 1_000 of them were allocated while
    // OFF, so the gate never saw their allocation.
    gate.record_alloc(1_000);
    gate.set_enabled(true);
    assert_eq!(gate.heap_live_bytes(), None, "no baseline seeded yet");

    gate.record_dealloc(1_000);
    let snap = gate.snapshot();
    assert_eq!(
        snap.live_delta_bytes, -1_000,
        "signed delta: no unsigned underflow"
    );

    // Zone live bytes at seed time are 9_000 (the 1_000 was already freed).
    assert!(gate.seed_baseline(9_000));
    assert!(
        !gate.seed_baseline(123),
        "a second seed in the same session is ignored"
    );
    assert_eq!(
        gate.heap_live_bytes(),
        Some(9_000),
        "baseline (zone - delta) + delta stays the true live bytes"
    );

    gate.record_alloc(500);
    assert_eq!(gate.heap_live_bytes(), Some(9_500));
    gate.record_dealloc(9_000 - 1_000);
    assert_eq!(gate.heap_live_bytes(), Some(1_500));
}

#[test]
fn alloc_on_free_off_never_inflates_the_next_session() {
    let gate = AllocGate::new();
    gate.set_enabled(true);
    gate.record_alloc(700);
    gate.set_enabled(false);
    gate.record_dealloc(700); // free while OFF: frozen session keeps the +700
    gate.set_enabled(true); // new session resets cleanly
    let snap = gate.snapshot();
    assert_eq!(snap.live_delta_bytes, 0);
    assert_eq!(snap.allocations, 0);
    assert_eq!(
        gate.heap_live_bytes(),
        None,
        "baseline cleared on re-enable"
    );
    // New session: zone live is the true 1_200 still live; seeding anchors absolutely.
    assert!(gate.seed_baseline(1_200));
    assert_eq!(gate.heap_live_bytes(), Some(1_200));
    gate.record_dealloc(200);
    assert_eq!(gate.heap_live_bytes(), Some(1_000));
}

#[test]
fn reenable_bumps_epoch_and_drops_stale_baseline() {
    let gate = AllocGate::new();
    gate.set_enabled(true);
    let first_epoch = gate.snapshot().epoch;
    assert!(gate.seed_baseline(4_000));
    gate.record_alloc(10);
    gate.set_enabled(false);
    assert_eq!(
        gate.heap_live_bytes(),
        Some(4_010),
        "the frozen session still reports its last seeded heap"
    );
    gate.set_enabled(true);
    let snap = gate.snapshot();
    assert!(snap.epoch > first_epoch, "each enable is a new session");
    assert_eq!(snap.live_delta_bytes, 0);
    assert_eq!(
        gate.heap_live_bytes(),
        None,
        "stale baseline must not leak across sessions"
    );
}

#[test]
fn seed_baseline_while_disabled_is_rejected() {
    let gate = AllocGate::new();
    assert!(!gate.seed_baseline(8_000));
    assert_eq!(gate.heap_live_bytes(), None);
}

#[test]
fn guard_enables_and_restores_previous_state() {
    let gate = AllocGate::new();
    {
        let _guard = AllocCountingGuard::enable_on(&gate);
        assert!(gate.is_enabled());
        gate.record_alloc(32);
        {
            let _nested = AllocCountingGuard::enable_on(&gate);
            assert!(gate.is_enabled());
        }
        assert!(
            gate.is_enabled(),
            "nested drop restores the enabled state it found"
        );
        assert_eq!(
            gate.snapshot().live_delta_bytes,
            32,
            "nested guard must not reset the session"
        );
    }
    assert!(!gate.is_enabled(), "outermost drop restores OFF");
    gate.record_alloc(32);
    assert_eq!(
        gate.snapshot().live_delta_bytes,
        32,
        "frozen after guard drop"
    );
}

#[test]
fn global_gate_drives_only_from_settings_memory_visibility() {
    let _lock = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        !is_alloc_counting_enabled(),
        "global gate starts (and is left) OFF"
    );
    let epoch0 = global_gate().snapshot().epoch;

    let mut session = SettingsSession::new(AppConfig::default());
    session.open_on_tab(SettingsTab::General, 0.0);
    assert!(
        !is_alloc_counting_enabled(),
        "visible on General: counting stays OFF"
    );

    session.select_tab(SettingsTab::MemoryAndPerformance, 1.0);
    assert!(
        is_alloc_counting_enabled(),
        "visible + Memory & Performance: counting turns ON"
    );
    assert!(global_gate().snapshot().epoch > epoch0);

    session.select_tab(SettingsTab::General, 2.0);
    assert!(
        !is_alloc_counting_enabled(),
        "leaving the Memory tab turns counting OFF"
    );

    session.select_tab(SettingsTab::MemoryAndPerformance, 3.0);
    assert!(is_alloc_counting_enabled());
    session.handle_visibility(false, 4.0);
    assert!(
        !is_alloc_counting_enabled(),
        "hiding Settings turns counting OFF"
    );

    session.handle_visibility(true, 5.0);
    assert!(
        is_alloc_counting_enabled(),
        "showing again on the Memory tab turns counting back ON"
    );

    session.handle_close();
    assert!(
        !is_alloc_counting_enabled(),
        "closing Settings turns counting OFF"
    );

    session.open_on_tab_deferred(SettingsTab::MemoryAndPerformance, 6.0);
    assert!(
        is_alloc_counting_enabled(),
        "deferred open onto Memory turns counting ON"
    );
    session.handle_close();
    assert!(!is_alloc_counting_enabled());

    // Direct API used by diagnostic/gate probes.
    assert!(set_alloc_counting_enabled(true));
    assert!(is_alloc_counting_enabled());
    assert!(set_alloc_counting_enabled(false));
    assert!(!is_alloc_counting_enabled());
}

/// Wave-4 away fix: the Memory tab switch turn must only flip the gate. No zone
/// seeding and no sampler run happen on the switching (main) thread; the baseline
/// is seeded later by the telemetry worker's first full sample, where
/// `baseline = zone_live - delta_now` keeps the displayed heap exact.
#[test]
fn memory_switch_defers_seeding_to_worker_first_sample() {
    use std::sync::Arc;

    use glance_core::settings::{SettingsSession, TelemetryPlan};
    use glance_core::telemetry::MemoryTelemetry;

    let _lock = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let mut session = SettingsSession::new(AppConfig::default()).with_telemetry_sampler(Arc::new(
        move |_phase, _seq| {
            counter.fetch_add(1, Ordering::Relaxed);
            MemoryTelemetry::default()
        },
    ));
    session.open_on_tab_deferred(SettingsTab::General, 0.0);
    assert!(!is_alloc_counting_enabled());

    assert!(session.select_tab_presampled(SettingsTab::MemoryAndPerformance, 1.0));
    assert!(
        is_alloc_counting_enabled(),
        "switch flips counting ON (AtomicBool only)"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "switch turn must not run the sampler (no zone walk on main)"
    );
    assert_eq!(
        gated_heap_live_bytes(),
        None,
        "switch turn must not seed the baseline"
    );

    session.schedule_rapid_sample(1.0);
    assert_eq!(
        session.telemetry_due(1.0, true),
        Some(TelemetryPlan::Full),
        "deferred rapid sample is due as a Full worker plan"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "planning the sample must not run it on the caller thread"
    );
    assert_eq!(gated_heap_live_bytes(), None);

    // Worker first sample: session traffic (including a free of an alloc made
    // while OFF, which legitimately drives the delta negative) is already in
    // the counters when the zone figure lands.
    let gate = global_gate();
    gate.record_alloc(100);
    gate.record_dealloc(180);
    assert_eq!(gate.snapshot().live_delta_bytes, -80);
    assert!(seed_alloc_counting_baseline(10_000));
    assert_eq!(
        gated_heap_live_bytes(),
        Some(10_000),
        "baseline = zone_live - delta_now, so heap == zone_live at the seed instant"
    );
    gate.record_alloc(50);
    assert_eq!(gated_heap_live_bytes(), Some(10_050));

    session.handle_close();
    assert!(!is_alloc_counting_enabled());
}
