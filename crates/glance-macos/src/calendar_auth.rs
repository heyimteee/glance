//! Re-export of the driver-agnostic Calendar authorization policy.
//!
//! The policy lives in `glance-core` so the whole grant flow is testable headlessly (Linux CI)
//! with a fake EventKit authorizer; this module keeps the macOS adapter's import path stable.

pub use glance_core::calendar_worker::*;
