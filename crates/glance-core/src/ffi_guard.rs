//! The one panic-containment guard for FFI callbacks (#114).
//!
//! Every Objective-C method, block and C callback in `glance-macos` crosses into Rust
//! through [`guard`] / [`guard_or`] (via the `objc_guard` seam there, which adds its
//! contained-panic counter and the block constructors). A panic inside `body` never
//! unwinds to the caller; instead it is reported once as a structured
//! `code=ffi.panic` diagnostic carrying the callback `context`, the panic `location`
//! (`file:line:col`) and the panic `message`.
//!
//! Privacy and bounds: the message is classified [`Event::private`](crate::diag::Event::private)
//! (hashed unless the log reveals private values) and truncated to
//! [`MAX_MESSAGE_CHARS`] characters; the location and context are public fields, like the
//! process panic hook's.
//!
//! Location capture: `catch_unwind` yields only the payload, not where the panic was
//! raised. A process-wide hook installed once ([`install_capture_hook`]) records the
//! message and location of the panic unfolding on the current thread into a thread-local
//! slot owned by the innermost active guard, then delegates to the previously installed
//! hook — so unguarded panics keep their normal reporting (the `diag` panic hook, or the
//! default stderr hook) exactly as before.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::sync::Once;

use crate::diag::{self, Level};

/// Longest panic message kept in an `ffi.panic` event, in characters.
pub const MAX_MESSAGE_CHARS: usize = 512;

struct CapturedPanic {
    message: String,
    location: String,
}

thread_local! {
    /// One slot per active guard frame on this thread; the hook fills the innermost slot.
    static CAPTURES: RefCell<Vec<Option<CapturedPanic>>> = const { RefCell::new(Vec::new()) };
}

static HOOK: Once = Once::new();

/// Installs the capture hook once for the process and runs `body` under a fresh slot.
///
/// Idempotent: later calls keep the first hook (and whatever it chained to), so the
/// `diag` panic hook composes either way round — this hook captures first, then delegates.
fn install_capture_hook() {
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
            capture(info);
            previous(info);
        }));
    });
}

/// Runs `f` against this thread's capture stack, returning `None` when the thread-local
/// is gone or borrowed (a guard frame is being pushed or popped on this thread).
fn with_slots<R>(f: impl FnOnce(&mut Vec<Option<CapturedPanic>>) -> R) -> Option<R> {
    CAPTURES
        .try_with(|slots| slots.try_borrow_mut().ok().map(|mut slots| f(&mut slots)))
        .ok()
        .flatten()
}

fn capture(info: &PanicHookInfo<'_>) {
    // The hook must never panic itself: a failed borrow simply loses the capture, and the
    // payload-derived fallback in `guard` still reports the message.
    if with_slots(|slots| {
        if let Some(slot) = slots.last_mut() {
            *slot = Some(CapturedPanic {
                message: payload_message(info.payload()),
                location: info
                    .location()
                    .map(|location| {
                        format!(
                            "{}:{}:{}",
                            location.file(),
                            location.line(),
                            location.column()
                        )
                    })
                    .unwrap_or_else(|| "unknown location".to_owned()),
            });
        }
    })
    .is_none()
    {
        // No active guard slot on this thread: nothing to fill.
    }
}

fn payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "<non-string panic payload>".to_owned())
}

fn bound_message(message: String) -> String {
    if message.chars().count() <= MAX_MESSAGE_CHARS {
        return message;
    }
    let mut bounded: String = message.chars().take(MAX_MESSAGE_CHARS).collect();
    bounded.push('…');
    bounded
}

fn push_slot() {
    if with_slots(|slots| slots.push(None)).is_none() {
        // Thread-local gone (thread teardown): the unslotted payload fallback applies.
    }
}

fn pop_slot() -> Option<CapturedPanic> {
    with_slots(|slots| slots.pop()).flatten().flatten()
}

/// Runs `body`, returning `Some(value)` on success. A panic does not unwind to the
/// caller: it is contained, logged once as `ffi.panic`, and reported as `None`.
pub fn guard<R>(context: &'static str, body: impl FnOnce() -> R) -> Option<R> {
    install_capture_hook();
    push_slot();
    let result = catch_unwind(AssertUnwindSafe(body));
    let captured = pop_slot();
    match result {
        Ok(value) => Some(value),
        Err(payload) => {
            let (message, location) = match captured {
                Some(captured) => (captured.message, captured.location),
                None => (payload_message(&*payload), "unknown location".to_owned()),
            };
            diag::event(Level::Error, "ffi.panic")
                .field("context", context)
                .field("location", location)
                .private("message", bound_message(message))
                .emit();
            None
        }
    }
}

/// Runs `body`, returning its value. A panic does not unwind to the caller: it is
/// contained, logged once as `ffi.panic`, and `fallback` is returned instead.
pub fn guard_or<R>(context: &'static str, fallback: R, body: impl FnOnce() -> R) -> R {
    guard(context, body).unwrap_or(fallback)
}
