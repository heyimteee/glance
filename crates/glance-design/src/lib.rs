//! Pure std-only design foundation for Glance's shared native UI (#131/#132).
//!
//! This leaf crate carries one authoritative token table, motion vocabulary, geometry,
//! exact shape containment and semantic icon mapping for both the Core Animation notch and
//! the AppKit Settings window. It has zero external dependencies.

pub mod geometry;
pub mod icon;
pub mod motion;
pub mod shape;
pub mod tokens;
