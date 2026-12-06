//! Panic containment for Objective-C callbacks.
//!
//! AppKit invokes our `define_class!` methods and block observers through an `extern "C"`
//! boundary. A Rust panic that unwinds out of that boundary is undefined behaviour (and would
//! abort the process), so the release profile unwinds and every callback that can touch Rust
//! state runs inside [`guarded`], which catches the panic, logs it once with the callback
//! label, and returns the callback's neutral fallback value.

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `body` and returns its value, or `fallback` after logging a contained panic.
pub fn guarded<R>(label: &'static str, fallback: R, body: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(payload) => {
            log_panic(label, &payload);
            fallback
        }
    }
}

/// Runs a void callback, containing a panic and logging it.
pub fn guarded_void(label: &'static str, body: impl FnOnce()) {
    guarded(label, (), body);
}

fn log_panic(label: &str, payload: &Box<dyn std::any::Any + Send>) {
    let message = payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| String::from("<non-string panic payload>"));
    // The panic hook has already logged the message and location; this records containment.
    glance_core::diag::event(glance_core::diag::Level::Error, "ffi.panic_contained")
        .field("callback", label)
        .field("message", message)
        .emit();
    crate::settings_window::note_contained_panic();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn guarded_returns_the_value_and_runs_the_body_once() {
        let calls = Cell::new(0);
        let value = guarded("test.value", 0, || {
            calls.set(calls.get() + 1);
            42
        });
        assert_eq!(value, 42);
        assert_eq!(calls.get(), 1);
    }

    // REG-060: see docs/regressions.md
    #[test]
    fn guarded_contains_a_panic_and_returns_the_fallback() {
        let value = guarded("test.panic", 7, || -> i32 {
            panic!("deliberate test panic");
        });
        assert_eq!(value, 7);
    }

    // REG-061, REG-062: see docs/regressions.md
    #[test]
    fn guarded_void_contains_a_panic() {
        guarded_void("test.void", || panic!("deliberate test panic"));
    }

    // REG-060, REG-062: see docs/regressions.md
    /// The containment contract at the actual seam: a panic raised inside a callback body never
    /// escapes the guarded closure, which is what keeps it from crossing the AppKit boundary.
    #[test]
    fn a_guarded_panic_is_not_observable_by_the_caller() {
        let escaped = catch_unwind(AssertUnwindSafe(|| {
            guarded_void("test.boundary", || panic!("inside callback"));
        }));
        assert!(escaped.is_ok(), "the guard must absorb the panic");
    }
}
