#![forbid(unsafe_code)]

extern crate self as glance_core;

pub mod alloc_gate;
pub mod autofill;
pub mod background;
pub mod battery;
pub mod calendar;
pub mod calendar_worker;
pub mod ceilings;
pub mod clock;
pub mod config;
pub mod contrast;
pub mod data_root;
pub mod diag;
pub mod display;
pub mod drop;
pub mod drop_payload;
pub mod effect;
pub mod ffi_guard;
pub mod focus;
#[cfg(feature = "harness")]
pub mod harness;
pub mod health;
// The implementation lives in `glance-app`; this path module keeps the live Settings matrix
// (`glance-macos/tests/settings_interaction_live.rs`) compiling while that off-limits test still
// imports `glance_core::hidden_gate`.
#[path = "../../glance-app/src/hidden_gate.rs"]
pub mod hidden_gate;
pub mod hotkey;
pub mod machine;
pub mod media;
pub mod media_adapter;
pub mod media_artwork;
pub mod media_clock;
pub mod media_session;
pub mod media_time;
pub mod motion;
pub mod platform;
pub mod presence;
pub mod presentation;
pub mod scheduler;
pub mod settings;
pub mod settings_geometry;
pub mod settings_page_build;
pub mod settings_registry;
pub mod share;
pub mod share_helper;
pub mod shelf;
pub mod store;
pub mod telemetry;
pub mod ui;
pub mod wake;
pub mod worker;
