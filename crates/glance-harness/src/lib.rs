//! Portable dev-only harness library surfaces shared with the compiled binary and contract tests.
//!
//! Shipped `glance-app` links none of this code (ADR 0009).

#![forbid(unsafe_code)]

pub mod shadow;
