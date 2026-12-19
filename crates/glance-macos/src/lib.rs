//! Thin macOS native FFI adapters implementing Glance's `PlatformBridge` seam.

pub mod airdrop;
pub mod alloc_gate;
pub mod app_identity;
pub mod artwork;
pub mod audio_activity;
pub mod autofill;
pub mod battery;
pub mod calendar;
pub mod calendar_auth;
pub mod display;
pub mod display_world;
pub mod drop;
pub mod focus;
pub mod fullscreen;
pub mod hover;
pub mod input_hub;
pub mod media;
pub mod media_adapter;
pub mod media_time;
pub mod memory;
pub mod objc_guard;
pub mod pasteboard;
pub mod power;
pub mod quicklook;
pub mod scheduler;
pub mod settings_window;
#[cfg(target_os = "macos")]
pub mod shadow_host;
pub mod shelf;
pub mod trash;
pub mod tray;
mod tray_icon_mask;
pub mod window;
