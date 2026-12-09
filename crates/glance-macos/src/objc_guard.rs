//! The one panic guard for every Objective-C / C callback into Rust (#114).
//!
//! AppKit invokes our `define_class!` methods and block observers through an `extern "C"`
//! boundary. A Rust panic that unwinds out of that boundary is undefined behaviour (and would
//! abort the process), so the release profile unwinds and every callback runs inside this
//! module: [`guard`] / [`guard_or`] (the pure core in `glance_core::ffi_guard`, which contains
//! the panic and logs it once as `ffi.panic` with its message and `file:line:col` location),
//! plus the contained-panic counter the harness reads.
//!
//! Blocks are guarded *by construction*: outside this file nobody calls `RcBlock::new` —
//! callbacks are built with [`guarded_block0`], [`guarded_block1`], [`guarded_block2`],
//! [`guarded_block3`], [`guarded_block1_ret`] or [`guarded_notification_block`], so an
//! unguarded trampoline cannot be written by accident. This file is likewise the only place
//! a raw `catch_unwind` may appear in the crate.

#[cfg(target_os = "macos")]
use std::ptr::NonNull;

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::encode::{EncodeArgument, EncodeReturn};
#[cfg(target_os = "macos")]
use objc2_foundation::NSNotification;

/// Runs `body`, returning `Some(value)` on success and `None` after containing (and
/// logging) a panic.
pub fn guard<R>(context: &'static str, body: impl FnOnce() -> R) -> Option<R> {
    let result = glance_core::ffi_guard::guard(context, body);
    if result.is_none() {
        crate::settings_window::note_contained_panic();
    }
    result
}

/// Runs `body`, returning its value, or `fallback` after containing (and logging) a panic.
pub fn guard_or<R>(context: &'static str, fallback: R, body: impl FnOnce() -> R) -> R {
    guard(context, body).unwrap_or(fallback)
}

/// Compatibility name for the guard-or-fallback shape existing callbacks already use;
/// identical to [`guard_or`].
pub fn guarded<R>(label: &'static str, fallback: R, body: impl FnOnce() -> R) -> R {
    guard_or(label, fallback, body)
}

/// Runs a void callback, containing a panic and logging it.
pub fn guarded_void(label: &'static str, body: impl FnOnce()) {
    let _result: Option<()> = guard(label, body);
}

/// Builds a zero-argument ObjC block whose body runs inside [`guarded_void`].
#[cfg(target_os = "macos")]
pub fn guarded_block0(
    context: &'static str,
    body: impl Fn() + 'static,
) -> RcBlock<dyn Fn() + 'static> {
    RcBlock::new(move || guarded_void(context, &body))
}

/// Builds a one-argument ObjC block whose body runs inside [`guarded_void`].
#[cfg(target_os = "macos")]
pub fn guarded_block1<A: Copy + EncodeArgument>(
    context: &'static str,
    body: impl Fn(A) + 'static,
) -> RcBlock<dyn Fn(A) + 'static> {
    RcBlock::new(move |arg: A| guarded_void(context, || body(arg)))
}

/// Builds a one-argument ObjC block that returns a value: on a contained panic the
/// `fallback` receives the same argument (for event monitors, the event passes through).
#[cfg(target_os = "macos")]
pub fn guarded_block1_ret<A: Copy + EncodeArgument, R: EncodeReturn>(
    context: &'static str,
    fallback: impl Fn(A) -> R + 'static,
    body: impl Fn(A) -> R + 'static,
) -> RcBlock<dyn Fn(A) -> R + 'static> {
    RcBlock::new(move |arg: A| guard(context, || body(arg)).unwrap_or_else(|| fallback(arg)))
}

/// Builds a two-argument ObjC block whose body runs inside [`guarded_void`].
#[cfg(target_os = "macos")]
pub fn guarded_block2<A: Copy + EncodeArgument, B: Copy + EncodeArgument>(
    context: &'static str,
    body: impl Fn(A, B) + 'static,
) -> RcBlock<dyn Fn(A, B) + 'static> {
    RcBlock::new(move |arg1: A, arg2: B| guarded_void(context, || body(arg1, arg2)))
}

/// Builds a three-argument ObjC block whose body runs inside [`guarded_void`].
#[cfg(target_os = "macos")]
pub fn guarded_block3<
    A: Copy + EncodeArgument,
    B: Copy + EncodeArgument,
    C: Copy + EncodeArgument,
>(
    context: &'static str,
    body: impl Fn(A, B, C) + 'static,
) -> RcBlock<dyn Fn(A, B, C) + 'static> {
    RcBlock::new(move |arg1: A, arg2: B, arg3: C| guarded_void(context, || body(arg1, arg2, arg3)))
}

/// Builds an `NSNotification` observer block whose body runs inside [`guarded_void`].
#[cfg(target_os = "macos")]
pub fn guarded_notification_block(
    context: &'static str,
    body: impl Fn(NonNull<NSNotification>) + 'static,
) -> RcBlock<dyn Fn(NonNull<NSNotification>) + 'static> {
    guarded_block1(context, body)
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

    #[test]
    fn guard_returns_some_on_success_and_none_on_a_contained_panic() {
        assert_eq!(guard("test.guard_ok", || 42), Some(42));
        let contained: Option<i32> = guard("test.guard_panic", || panic!("deliberate"));
        assert_eq!(contained, None);
    }

    #[test]
    fn guard_or_returns_the_body_value_on_success() {
        assert_eq!(guard_or("test.guard_or_ok", 7, || 9), 9);
        assert_eq!(
            guard_or("test.guard_or_panic", 7, || panic!("deliberate")),
            7
        );
    }

    #[test]
    fn a_nested_guard_still_contains_at_the_inner_frame() {
        guarded_void("test.outer", || {
            guarded_void("test.inner", || panic!("inner"));
        });
        assert_eq!(guard("test.after_nested", || 1), Some(1));
    }
}
