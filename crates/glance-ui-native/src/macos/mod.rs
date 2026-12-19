//! macOS native backends: real AppKit controls for Settings and Core Animation layers for the
//! notch/window surfaces. Both are driven by the same pure kernel patches as the headless test
//! backend.

pub mod appkit_backend;
pub mod layer_backend;
#[cfg(target_os = "macos")]
pub mod notch_panel_native;
#[cfg(target_os = "macos")]
pub mod settings_window_native;

pub use appkit_backend::AppKitBackend;
pub use layer_backend::LayerBackend;
#[cfg(target_os = "macos")]
pub use notch_panel_native::NativeNotchPanel;
#[cfg(target_os = "macos")]
pub use settings_window_native::NativeSettingsPanel;

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs an AppKit/Core Animation operation through `catch_unwind` so a Rust panic cannot unwind
/// out of a Core Animation transaction or an Objective-C callback boundary.
pub(crate) fn objc_guard<R>(context: &'static str, fallback: R, body: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(_) => {
            eprintln!("[glance-ui-native] contained panic in {context}");
            fallback
        }
    }
}

/// Void form of [`objc_guard`].
pub(crate) fn objc_guard_void(context: &'static str, body: impl FnOnce()) {
    objc_guard(context, (), body);
}
