//! Behavioural proof for the one FFI panic guard (#114): a contained panic is logged as
//! `ffi.panic` with the panic message and the panic location, and never unwinds to the caller.
//! This file is its own test binary because `diag::start` is process-wide (first start wins).

use std::cell::Cell;
use std::sync::Once;
use std::time::Duration;

use glance_core::diag::{self, Config};
use glance_core::ffi_guard::{guard, guard_or};

static START: Once = Once::new();

fn start_test_logger() {
    START.call_once(|| {
        let dir =
            std::env::temp_dir().join(format!("glance-ffi-guard-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create ffi guard test dir");
        let mut config = Config::new(dir.join("Glance.log"));
        config.reveal_private = true;
        assert!(diag::start(config), "first diag start wins in this binary");
    });
}

// REG-T114-1: see docs/regressions.md
#[test]
fn a_contained_panic_logs_message_and_location_and_returns_the_fallback() {
    start_test_logger();

    assert_eq!(guard("ffi_guard_test.ok", || 42), Some(42));
    assert_eq!(guard_or("ffi_guard_test.ok_or", 7, || 9), 9);

    let panic_line = Cell::new(0_u32);
    let contained = guard_or("ffi_guard_test", 7, || {
        panic_line.set(line!() + 1);
        panic!("ffi-guard-token-114-unique")
    });
    assert_eq!(contained, 7, "a contained panic returns the fallback");

    let none_result: Option<i32> =
        guard("ffi_guard_test.none", || panic!("ffi-guard-none-token-114"));
    assert_eq!(none_result, None, "guard reports a contained panic as None");

    assert!(
        diag::flush(Duration::from_secs(2)),
        "diag flush reaches the file"
    );
    let recent = diag::recent();
    let line = recent
        .iter()
        .find(|entry| {
            entry.contains("code=ffi.panic")
                && entry.contains("context=ffi_guard_test")
                && entry.contains("ffi-guard-token-114-unique")
        })
        .unwrap_or_else(|| panic!("no ffi.panic line with message in diag recent: {recent:?}"));
    let expected_location = format!("ffi_guard.rs:{}:", panic_line.get());
    assert!(
        line.contains(&expected_location),
        "ffi.panic line must carry the panic file:line:col location ({expected_location}): {line}"
    );
    assert!(
        recent.iter().any(|entry| {
            entry.contains("code=ffi.panic")
                && entry.contains("context=ffi_guard_test.none")
                && entry.contains("ffi-guard-none-token-114")
        }),
        "guard() must log its contained panic too: {recent:?}"
    );
}
