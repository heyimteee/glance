//! Signal handling for the runner. A handler only records the signal; the run loop polls it and
//! performs the same group-stop and session cleanup as a guard failure.

use std::sync::atomic::{AtomicI32, Ordering};

static PENDING: AtomicI32 = AtomicI32::new(0);

extern "C" fn handler(signal: libc::c_int) {
    PENDING.store(signal, Ordering::SeqCst);
}

/// Install handlers for SIGINT, SIGTERM and SIGHUP. Safe to call more than once.
#[allow(unsafe_code)]
pub fn install() -> Result<(), String> {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: `handler` is a valid `extern "C"` function with the signal-handler signature;
        // it only performs an atomic store, which is async-signal-safe.
        let previous = unsafe { libc::signal(signal, handler as *const () as libc::sighandler_t) };
        if previous == libc::SIG_ERR {
            return Err(format!("cannot install handler for signal {signal}"));
        }
    }
    Ok(())
}

/// Take the pending signal, if any.
pub fn take() -> Option<i32> {
    let signal = PENDING.swap(0, Ordering::SeqCst);
    (signal != 0).then_some(signal)
}

/// A human-readable signal name for the journal.
pub fn name(signal: i32) -> &'static str {
    match signal {
        libc::SIGINT => "SIGINT",
        libc::SIGTERM => "SIGTERM",
        libc::SIGHUP => "SIGHUP",
        _ => "signal",
    }
}
