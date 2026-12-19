//! Native AppKit and Core Animation backends plus the event-driven surface runtime.
//!
//! `glance-core::ui` owns the pure view/layout/reconcile/hit/a11y kernel. This crate binds that
//! kernel to renderer backends: a headless [`recording::RecordingBackend`] for deterministic
//! Linux/macOS tests, real AppKit controls ([`macos::AppKitBackend`]) and Core Animation layers
//! ([`macos::LayerBackend`]), all driven by one [`runtime::SurfaceSession`].

pub mod backend;
pub mod notch_host;
pub mod recording;
pub mod runtime;
pub mod settings_host;

#[cfg(target_os = "macos")]
pub mod macos;
