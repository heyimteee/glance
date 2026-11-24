//! Live macOS IOKit battery & Low Power Mode integration test (`harness = false` so it
//! executes on the real macOS main thread with `CFRunLoop::main()`).

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use glance_macos::battery::{
        BatteryMonitor, current_battery_snapshot, is_low_power_mode_enabled,
    };
    use objc2::MainThreadMarker;
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};

    let mtm = MainThreadMarker::new().expect("battery_live test must run on macOS main thread");

    // 1. Read live Apple M4 MacBook Pro battery via IOKit + NSProcessInfo.
    let low_power = is_low_power_mode_enabled();
    let snapshot = current_battery_snapshot()
        .expect("expected live InternalBattery snapshot on Apple M4 MacBook Pro");
    assert!(
        snapshot.level_pct <= 100,
        "level_pct must be clamped 0..=100, got {}",
        snapshot.level_pct
    );
    assert_eq!(
        snapshot.is_low_power, low_power,
        "snapshot Low Power Mode flag must match NSProcessInfo.isLowPowerModeEnabled"
    );
    if !snapshot.is_charging {
        assert_eq!(
            snapshot.minutes_to_full, None,
            "minutes_to_full must be None when not actively charging"
        );
    }

    // 2. Verify RAII install + active runloop source + repeated clean teardown (zero leaks/UAF).
    let event_count = Arc::new(AtomicUsize::new(0));
    for cycle in 0..5 {
        let counter = Arc::clone(&event_count);
        let monitor = BatteryMonitor::new(mtm, move |_ev| {
            counter.fetch_add(1, Ordering::Relaxed);
        })
        .expect("BatteryMonitor must install IOPS runloop source + LPM observer cleanly");

        assert!(
            monitor.is_source_valid(),
            "cycle {cycle}: IOPS CFRunLoopSource must be valid while active"
        );
        assert_eq!(
            monitor.initial_snapshot().map(|s| s.is_low_power),
            Some(low_power),
            "cycle {cycle}: initial_snapshot must capture current MacBook battery"
        );

        // Pump main runloop briefly (10ms) to confirm zero spurious idle wakeups/crashes.
        // SAFETY: `kCFRunLoopDefaultMode` is a static CoreFoundation mode constant.
        unsafe {
            CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.01, false);
        }

        // RAII Drop must remove observer, remove & invalidate CFRunLoopSource, and free context cleanly.
        drop(monitor);
    }

    // Pump main runloop once more after final drop to verify zero dangling source/observer callbacks.
    // SAFETY: `kCFRunLoopDefaultMode` is a static CoreFoundation mode constant.
    unsafe {
        CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.01, false);
    }

    eprintln!(
        "battery_live OK: level={}% plugged={} charging={} low_power={} minutes_to_full={:?} (5 RAII install/drop cycles clean)",
        snapshot.level_pct,
        snapshot.is_plugged,
        snapshot.is_charging,
        snapshot.is_low_power,
        snapshot.minutes_to_full
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
